// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use futures::FutureExt;
use futures::future::BoxFuture;
use madops_base_core::clock::SharedClock;
use madops_base_core::context::{CallResult, HeldTo, NestedCallOptions, OperationInfo};
use madops_base_core::db::{Database, Db, TxOptions};
use madops_base_core::error::{Error, ErrorCode, FieldProblem, NeedsPerson, ToolError, unauthenticated};
use madops_base_core::ids::{is_uuid, uuidv7};
use madops_base_core::memo::Memo;
use madops_base_core::origins::{ORIGIN_REFUSED, origin_host};
use madops_base_core::outbox::{AppendOptions, append_action, append_read};
use madops_base_core::params;
use madops_base_core::reservations::Reservations;
use madops_base_core::permission::{CheckedTool, PermissionCheck, PermissionDecision, PermissionRequest, Right};
use madops_base_core::secrets::{PutSecret, secrets};
use madops_base_core::staff_mcp::READS;
use madops_base_core::tenant::{INTERNAL_AGENTS, PrincipalKind, TenantContext};
use madops_base_core::tool::{ActionClass, Calls, CostEstimate, Exposure, OPERATOR_OWN_MODULES, RoleAction, SensitiveKind, Surface, Tool, ToolScope, may_call};
use madops_base_core::typed_secrets::{given_as_shown, without_typed_secrets};
use madops_base_core::visibility::{RecordVisibility, seen_by_both, sees_nothing};
use serde_json::{Map, Value};

use crate::call::*;
use crate::hidden::{NO_SUCH_TOOL, answers_as_missing, unknown_tool};
use crate::operations::*;
use crate::registry::Registry;
use crate::services::CallServices;

pub(crate) fn boxed<F: std::future::Future>(make: impl FnOnce() -> F) -> std::pin::Pin<Box<F>> {
    Box::pin(make())
}

pub const AGENT_BULK_LIMIT: usize = 20;
pub const WRITES_PER_TRANSACTION: usize = 50;
pub const MAX_NESTED_DEPTH: usize = 8;
pub const INGRESS_OPERATION_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;
pub const DERIVED_REPLAY_NOTE: &str = "This call matched one made in the last 10 minutes with the same input, so it was not done again and the saved result is returned. To do it again on purpose, call again with a new operation_id.";
pub const WALLET_REFUSED_ACTION: &str = "wallet.refused";
const SHOWN_ONCE_PURPOSE: &str = "tools.shown-once";
const SEALED: &str = "$shownOnce";
const OWN_SESSION_SURFACES: [Surface; 3] = [Surface::Web, Surface::Rest, Surface::Cli];
const INSUFFICIENT_PRIVILEGE: &str = "42501";

pub type UnexpectedError = Arc<dyn Fn(&str, &str) + Send + Sync>;

#[async_trait::async_trait]
pub trait JournalFlush: Send + Sync {
    async fn flush(&self) -> Result<(), Error>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strictness {
    Fail,
    Lenient,
}

pub struct RuntimeOptions {
    pub registry: Arc<Registry>,
    pub permissions: Arc<dyn PermissionCheck>,
    pub operations: Arc<dyn OperationStore>,
    pub database: Option<Database>,
    pub journal: Option<Arc<dyn JournalFlush>>,
    pub clock: SharedClock,
    pub on_unexpected_error: Option<UnexpectedError>,
    pub undeclared_nested_writes: Option<Strictness>,
    pub hidden_outputs: Option<Strictness>,
    pub seams: madops_base_core::seams::Seams,
}

pub(crate) struct Inner {
    pub registry: Arc<Registry>,
    pub permissions: Arc<dyn PermissionCheck>,
    pub operations: Arc<dyn OperationStore>,
    pub database: Option<Database>,
    pub journal: Option<Arc<dyn JournalFlush>>,
    pub clock: SharedClock,
    pub on_unexpected_error: Option<UnexpectedError>,
    pub slots: crate::receive::Slots,
    pub provider_places: Arc<tokio::sync::Semaphore>,
    pub undeclared_writes: Strictness,
    pub hidden_outputs: Strictness,
    pub seams: madops_base_core::seams::Seams,
    pub failures: crate::failures::Failures,
}

#[derive(Clone)]
pub struct Runtime(pub(crate) Arc<Inner>);

fn production() -> bool {
    std::env::var("NODE_ENV").as_deref() == Ok("production")
}

pub(crate) fn describe_principal(kind: PrincipalKind) -> String {
    let words = kind.as_str().replace('-', " ");
    let an = words.starts_with(['a', 'e', 'i', 'o']) || (words.starts_with('u') && !words.starts_with("use") && !words.starts_with("uni"));
    format!("A{} {words}", if an { "n" } else { "" })
}

const CALLERS: [PrincipalKind; 6] = [PrincipalKind::User, PrincipalKind::ConnectedAssistant, PrincipalKind::InAppAssistant, PrincipalKind::Routine, PrincipalKind::App, PrincipalKind::Operator];

pub(crate) fn run_by_platform(tool: Option<&Tool>) -> bool {
    tool.is_some_and(|tool| !tool.principals.iter().any(|kind| CALLERS.contains(kind)))
}

pub(crate) fn approved_by_person(kind: PrincipalKind) -> bool {
    INTERNAL_AGENTS.contains(&kind) || kind == PrincipalKind::Workflow
}

fn forbidden(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::Forbidden, message)
}

fn not_found() -> ToolError {
    ToolError::new(ErrorCode::NotFound, "Not found.")
}

fn needs_sub_account(tool: &str, kind: PrincipalKind) -> String {
    let how = if kind == PrincipalKind::App { "name it in Sub-Account-Id (--sub-account in the command line)" } else { "choose one" };
    format!("{tool} runs in a Sub-account; {how}.")
}

fn operation_conflict() -> ToolError {
    ToolError::new(ErrorCode::OperationConflict, "This operation id was already used with a different tool or input. Use a new operation id.")
}

pub(crate) fn not_finished() -> ToolError {
    let mut error = ToolError::new(ErrorCode::OperationInProgress, "This operation is still running. Retry with the same operation id.");
    error.retry_after_seconds = Some(1);
    error
}

pub(crate) fn still_running(record: &OperationRecord, at: i64) -> ToolError {
    if record.lease_until.is_none_or(|until| until > at) {
        return not_finished();
    }
    let why = match &record.never {
        None => "nothing can tell what that work did".to_owned(),
        Some(never) => format!("it may not run again: {}", never.strip_suffix('.').unwrap_or(never)),
    };
    let mut error = ToolError::new(
        ErrorCode::OperationInProgress,
        format!(
            "This operation ({}) stopped part-way and {why}, so it is not run again. Check whether it took effect; if not, send it again with a new operation id.",
            record.tool
        ),
    );
    error.retry_after_seconds = Some(1.max(((record.expires_at - at) as f64 / 1000.0).ceil() as i64) as u64);
    error.stopped_outside = Some(madops_base_core::error::StoppedOutside { tool: record.tool.clone(), never: record.never.clone() });
    error
}

fn conflicts(record: &OperationRecord, tool: &str, operation: &Operation) -> bool {
    record.tool != tool || record.input_hash != operation.input_hash
}

fn exports_in_bulk(tool: &Tool) -> bool {
    tool.sensitive.as_ref().is_some_and(|s| s.kind == SensitiveKind::BulkExport)
}

fn missing_export() -> ToolError {
    ToolError::not_found("This completed export is unavailable or has expired. Start a new export if you still need it.")
}

const ACCESS: &str = "$access";

fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (at, b)| n | (u32::from(*b) << (16 - 8 * at)));
        for at in 0..=chunk.len() {
            out.push(char::from(ALPHABET[((n >> (18 - 6 * at)) & 63) as usize]));
        }
    }
    out
}

fn leaves_a_line(call: &Prepared) -> bool {
    let tenant = call.tenant();
    (tenant.principal.kind == PrincipalKind::Operator || tenant.staff_mcp) && call.via.is_empty()
}

fn access_of(call: &Prepared, allowed: &Allowed) -> String {
    use sha2::{Digest, Sha256};
    let tenant = call.tenant();
    let sees = &allowed.visibility;
    let sorted = |list: Option<&Vec<String>>| {
        list.map_or(Value::Null, |list| {
            let mut list = list.clone();
            list.sort_by(|a, b| madops_base_core::json::js_cmp(a, b));
            Value::from(list)
        })
    };
    let parts = serde_json::json!([
        tenant.account_id,
        tenant.sub_account_id,
        tenant.principal.kind.as_str(),
        tenant.principal.id,
        tenant.principal.on_behalf_of,
        tenant.permission_version,
        tenant.brand_id,
        allowed.grant_id,
        sees.viewer_id,
        sees.only_assigned,
        sorted(Some(&sees.hidden_fields)),
        sorted(sees.modules_off.as_ref()),
        sorted(sees.record_ids.as_ref()),
        sorted(sees.sub_accounts.as_ref()),
    ]);
    base64url(&Sha256::digest(madops_base_core::json::stringify(&parts).as_bytes()))
}

fn kept_for(kept: &Value, access: &str) -> Result<Value, ToolError> {
    match kept.as_object() {
        Some(record) if record.get(ACCESS).and_then(Value::as_str) == Some(access) => Ok(record.get("kept").cloned().unwrap_or(Value::Null)),
        _ => Err(ToolError::new(
            ErrorCode::OperationConflict,
            "Your access changed since this export was made, so it is not answered again. Export again with a new operation id.",
        )),
    }
}

fn utf16_prefix(text: &str, units: usize) -> String {
    let mut taken = 0;
    text.chars()
        .take_while(|c| {
            taken += c.len_utf16();
            taken <= units
        })
        .collect()
}

fn secret_paths_of(tool: &Tool) -> Vec<&'static str> {
    let mut paths: Vec<&'static str> = tool.shown_once.clone();
    paths.extend(tool.not_shown_once.iter().copied());
    if let Some((bearer, _)) = &tool.bearer {
        paths.extend(bearer.iter().copied());
    }
    paths
}

fn slot_set(data: &mut Value, path: &str, value: Value) -> bool {
    let parts: Vec<&str> = path.split('.').collect();
    let (last, head) = parts.split_last().unwrap_or((&"", &[]));
    let mut at = data;
    for part in head {
        match at.get_mut(*part) {
            Some(next) if next.is_object() => at = next,
            _ => return false,
        }
    }
    match at.as_object_mut() {
        Some(holder) if holder.contains_key(*last) => {
            holder.insert((*last).to_owned(), value);
            true
        }
        _ => false,
    }
}

fn slot_get(data: &Value, path: &str) -> Option<Value> {
    let mut at = data;
    let parts: Vec<&str> = path.split('.').collect();
    let (last, head) = parts.split_last()?;
    for part in head {
        at = at.get(*part)?;
    }
    at.as_object()?.get(*last).cloned()
}

pub fn without_bearer(data: &Value, paths: &[&str]) -> Value {
    let mut out = data.clone();
    for path in paths {
        out = nulled(&out, &path.split('.').collect::<Vec<_>>());
    }
    out
}

fn nulled(value: &Value, path: &[&str]) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(|item| nulled(item, path)).collect()),
        Value::Object(record) => {
            let Some((head, rest)) = path.split_first() else { return value.clone() };
            if !record.contains_key(*head) {
                return value.clone();
            }
            let mut copy = record.clone();
            let next = if rest.is_empty() { Value::Null } else { nulled(&record[*head], rest) };
            copy.insert((*head).to_owned(), next);
            Value::Object(copy)
        }
        _ => value.clone(),
    }
}

fn without_secrets(tool: &Tool, data: &Value) -> Value {
    let mut copy = data.clone();
    for path in &tool.shown_once {
        if let Some(value) = slot_get(&copy, path) {
            let blank = match value {
                Value::String(_) => Value::String(String::new()),
                Value::Array(_) => Value::Array(Vec::new()),
                _ => Value::Null,
            };
            slot_set(&mut copy, path, blank);
        }
    }
    let mut paths: Vec<&str> = tool.not_shown_once.clone();
    if let Some((bearer, _)) = &tool.bearer {
        paths.extend(bearer.iter().copied());
    }
    without_bearer(&copy, &paths)
}

async fn seal_shown_once(tool: &Tool, data: &Value, db: Option<&Db>, outer_secret: bool, most: usize) -> Result<Value, Error> {
    let paths = secret_paths_of(tool);
    let Some(db) = db else { return Ok(data.clone()) };
    if (paths.is_empty() && !outer_secret) || !data.is_object() {
        return Ok(data.clone());
    }
    let whole = madops_base_core::json::stringify(&serde_json::json!({ "whole": data }));
    let kept = if paths.is_empty() { Value::Null } else { without_secrets(tool, data) };
    let id = secrets::put_up_to(db, PutSecret { purpose: SHOWN_ONCE_PURPOSE.into(), value: whole, sub_account_id: None }, most).await?;
    let mut out = Map::new();
    out.insert(SEALED.into(), Value::String(id));
    out.insert("data".into(), kept);
    Ok(Value::Object(out))
}

async fn open_shown_once(kept: &Value, db: Option<&Db>) -> Result<Value, Error> {
    let Some(id) = kept.as_object().and_then(|k| k.get(SEALED)) else { return Ok(kept.clone()) };
    let opened = match db {
        Some(db) => secrets::get(db, id.as_str().unwrap_or(""), SHOWN_ONCE_PURPOSE).await?,
        None => None,
    };
    let Some(opened) = opened else { return Err(Error::other("a replayed answer's sealed fields are gone")) };
    let sealed: Value = serde_json::from_str(&opened).map_err(|e| Error::other(e.to_string()))?;
    if let Some(whole) = sealed.get("whole") {
        return Ok(madops_base_core::json::normalize_numbers(whole.clone()));
    }
    let mut copy = kept.get("data").cloned().unwrap_or(Value::Null);
    if let Some(sealed) = sealed.as_object() {
        for (path, value) in sealed {
            slot_set(&mut copy, path, value.clone());
        }
    }
    Ok(copy)
}

fn answered_ids(data: &Value) -> Vec<String> {
    let mut ids = Vec::new();
    let mut id_of = |value: &Value| {
        if let Some(id) = value.get("id").and_then(Value::as_str) {
            if is_uuid(&id.to_ascii_lowercase()) {
                ids.push(id.to_owned());
            }
        }
    };
    if data.is_object() {
        id_of(data);
    }
    if let Some(object) = data.as_object() {
        for value in object.values() {
            match value {
                Value::Array(items) => items.iter().filter(|v| v.is_object()).for_each(&mut id_of),
                other if other.is_object() => id_of(other),
                _ => {}
            }
        }
    }
    ids
}

async fn may_undo(db: &Db, entry_id: &str) -> Result<(), Error> {
    if !is_uuid(&entry_id.to_ascii_lowercase()) {
        return Err(Error::other(format!("A call undoes an Activity log entry by its id; {} is not one.", madops_base_core::json::stringify(&Value::String(entry_id.into())))));
    }
    let row = db
        .query_opt(
            "SELECT a.action_class = 'reversible' AS reversible,
            EXISTS (SELECT 1 FROM activity_log u WHERE u.account_id = a.account_id AND u.undo_of = a.id) AS undone
     FROM activity_log a
     WHERE a.account_id = tenancy.account_id() AND a.id = $1::uuid
       AND (a.sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[]) OR (a.sub_account_id IS NULL AND (SELECT tenancy.sub_account_id()) IS NULL))",
            params![entry_id],
        )
        .await?;
    let Some(entry) = row else { return Err(Error::other(format!("Activity log entry {entry_id} is not in this call's scope, so the call cannot undo it."))) };
    if entry.bool("reversible") != Some(true) {
        return Err(Error::other(format!("Activity log entry {entry_id} is not reversible, so the call cannot undo it.")));
    }
    if entry.bool("undone") == Some(true) {
        return Err(Error::other(format!("Activity log entry {entry_id} was already undone.")));
    }
    Ok(())
}

fn path_text(item: &madops_base_schema::PathItem) -> String {
    match item {
        madops_base_schema::PathItem::Key(key) => key.clone(),
        madops_base_schema::PathItem::Index(at) => at.to_string(),
    }
}

pub(crate) fn parse_input(tool: &Tool, raw: &Value) -> Result<Value, ToolError> {
    let input = madops_base_schema::parse_input(tool.name, &tool.input, Some(raw)).map_err(|error| {
        ToolError::invalid(error.message).with_fields(error.fields.into_iter().map(|f| FieldProblem::new(f.path, f.message)).collect())
    })?;
    match given_as_shown(&tool.input, &input) {
        Some(why) => Err(ToolError::invalid(why)),
        None => Ok(input),
    }
}

fn refuse_other_places(tool: &Tool, tenant: &TenantContext, input: &Value) -> Result<(), ToolError> {
    for field in &tool.account_ids {
        if input.get(*field).is_some_and(|v| !v.is_null()) {
            return Err(forbidden(format!("{field} names an Account-level object; from a Sub-account session {} acts on that Sub-account's own.", tool.name))
                .with_field(*field, "Name it at Account scope only."));
        }
    }
    let own = |value: Option<&Value>, place: Option<&str>| match value {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => Some(s.as_str()) == place,
        Some(_) => false,
    };
    let ids_ok = match input.get("subAccountIds") {
        Some(Value::Array(ids)) => ids.iter().all(|id| id.as_str() == tenant.sub_account_id.as_deref()),
        _ => true,
    };
    if !own(input.get("subAccountId"), tenant.sub_account_id.as_deref()) || !own(input.get("accountId"), Some(&tenant.account_id)) || !ids_ok {
        return Err(not_found());
    }
    Ok(())
}

const STEPS_TOOLS: &str = "The tools this AI step was given do not let it";
const PUBLISHERS_TOOLS: &str = "The tools of the assistant that published this workflow do not let it";
const PUBLISHERS_ROLE: &str = "The publisher's Role does not allow the workflow to";

fn provider_places(database: Option<&Database>) -> usize {
    database.map_or(1, |database| (database.app.status().max_size * 2 / 5).max(1))
}

impl Runtime {
    pub fn new(options: RuntimeOptions) -> Self {
        let strict = if production() { Strictness::Lenient } else { Strictness::Fail };
        Self(Arc::new(Inner {
            registry: options.registry,
            permissions: options.permissions,
            operations: options.operations,
            provider_places: Arc::new(tokio::sync::Semaphore::new(provider_places(options.database.as_ref()))),
            database: options.database,
            journal: options.journal,
            clock: options.clock,
            on_unexpected_error: options.on_unexpected_error,
            slots: crate::receive::Slots::default(),
            undeclared_writes: options.undeclared_nested_writes.unwrap_or(strict),
            hidden_outputs: options.hidden_outputs.unwrap_or(strict),
            seams: options.seams,
            failures: Default::default(),
        }))
    }

    pub fn registry(&self) -> &Arc<Registry> {
        &self.0.registry
    }

    pub fn now(&self) -> i64 {
        self.0.clock.now()
    }

    pub fn seams(&self) -> &madops_base_core::seams::Seams {
        &self.0.seams
    }

    pub fn database(&self) -> Option<&Database> {
        self.0.database.as_ref()
    }

    pub(crate) fn slots(&self) -> &crate::receive::Slots {
        &self.0.slots
    }

    pub(crate) async fn guide_of(&self, name: &str, tenant: &TenantContext, inherited: Option<&AccountGuide>) -> Option<AccountGuide> {
        if let Some(inherited) = inherited.filter(|guide| guide.account_id == tenant.account_id) {
            return Some(inherited.clone());
        }
        let tool = self.0.registry.get(name)?;
        tool.spends.as_ref()?;
        let reservations = self.0.seams.find::<dyn Reservations>()?;
        match reservations.guide_for(&tenant.account_id).await? {
            Ok(price) => Some(AccountGuide { account_id: tenant.account_id.clone(), price }),
            Err(error) => {
                self.report(&error.to_string(), name);
                None
            }
        }
    }

    pub async fn run(&self, name: &str, input: Value, call: CallOptions) -> CallResult {
        let this = self.clone();
        let name = name.to_owned();
        let tenant = call.tenant.clone();
        let host = madops_base_core::db::request_host();
        let until = madops_base_core::outside::until();
        let task = tokio::spawn({
            let name = name.clone();
            madops_base_core::db::REQUEST_HOST.scope(host, madops_base_core::outside::cut_at(until, async move { this.run_here(&name, input, call).await }))
        });
        let result = match task.await {
            Ok(result) => result,
            Err(joined) => {
                let message = joined.try_into_panic().ok().and_then(|p| p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| (*s).to_owned()))).unwrap_or_else(|| "the call stopped".into());
                self.as_missing(&name, &tenant, self.failure(Fail::Error(Error::Other(message)), &name))
            }
        };
        self.note_failure(&name, &tenant, &result);
        result
    }

    async fn run_here(&self, name: &str, input: Value, call: CallOptions) -> CallResult {
        let attempt = async {
            let origin = self.later_part_of(name, &call)?;
            if let Some(part_of) = &call.part_of {
                self.ran_before(&call, part_of).await?;
            }
            let guide = self.guide_of(name, &call.tenant, None).await;
            let prepared = self.prepare(name, &input, &call, Origin { guide, ..origin })?;
            boxed(|| self.in_transaction_or(prepared, call.before_release.clone(), None)).await
        };
        match attempt.await {
            Ok(result) => self.as_missing(name, &call.tenant, result),
            Err(fail) => self.as_missing(name, &call.tenant, self.failure(fail, name)),
        }
    }

    pub(crate) fn report(&self, problem: &str, tool: &str) {
        if let Some(report) = &self.0.on_unexpected_error {
            report(problem, tool);
        }
    }

    fn unknown_tool_for(&self, name: &str, kind: PrincipalKind) -> ToolError {
        unknown_tool(name, &self.0.registry.closest(name, 3, Some(kind)))
    }

    fn as_missing(&self, name: &str, tenant: &TenantContext, result: CallResult) -> CallResult {
        match &result {
            CallResult::Err(error) if error.code == ErrorCode::UnknownTool && error.message == NO_SUCH_TOOL => CallResult::Err(self.unknown_tool_for(name, tenant.principal.kind)),
            _ => result,
        }
    }

    pub(crate) fn failure(&self, fail: Fail, tool: &str) -> CallResult {
        match fail {
            Fail::ApprovalRequired(error) | Fail::Propagated(_, error) | Fail::Error(Error::Tool(error)) => CallResult::Err(error),
            Fail::Error(Error::Db(error)) if error.code() == Some("22003") => CallResult::Err(ToolError::invalid("A number in the input is too large to keep; give a smaller one.")),
            Fail::Error(Error::NeedsPerson(error)) => CallResult::Err(forbidden(error.message)),
            Fail::Error(error) => {
                let again = error.may_go_again();
                if again.is_none() || error.no_connection() {
                    self.report(&error.to_string(), tool);
                }
                CallResult::Err(again.unwrap_or_else(|| ToolError::new(ErrorCode::Internal, "Something went wrong on our side.")))
            }
        }
    }

    fn later_part_of(&self, name: &str, call: &CallOptions) -> Result<Origin, Fail> {
        let Some(part_of) = &call.part_of else { return Ok(Origin::default()) };
        let outer = self.0.registry.get(&part_of.tool);
        let Some(outer) = outer.filter(|outer| outer.includes(name) && outer.sensitive.is_none()) else {
            return Err(Error::other(format!("{name} was called as part of {} (CallOptions.partOf), which must be a tool that includes it and is never a sensitive action.", part_of.tool)).into());
        };
        let kind = call.tenant.principal.kind;
        if !may_call(&outer, kind, false) {
            return Err(forbidden(format!("{} may not call {}.", describe_principal(kind), outer.name)).into());
        }
        if let Exposure::ClosedTo { surfaces, reason } = &outer.exposure {
            if surfaces.contains(&call.surface) {
                return Err(ToolError::new(ErrorCode::ClosedToSurface, *reason).into());
            }
        }
        if outer.scope == ToolScope::SubAccount && call.tenant.sub_account_id.is_none() {
            return Err(ToolError::invalid(needs_sub_account(outer.name, kind)).into());
        }
        if outer.scope == ToolScope::Account && call.tenant.sub_account_id.is_some() {
            let mut error = forbidden(format!("{} is an Account-level action; a Sub-account session cannot take it.", outer.name));
            error.next = outer.from_sub_account.map(str::to_owned);
            return Err(error.into());
        }
        Ok(Origin { via: vec![outer.name.to_owned()], detached: true, part_of: vec![outer.name.to_owned()], checked_as: Some(CheckedAs::of(&outer)), held_to_rights_now: true, ..Origin::default() })
    }

    async fn ran_before(&self, call: &CallOptions, part_of: &PartOf) -> Result<(), Fail> {
        let tenant = call.tenant.clone();
        let found = match &self.0.database {
            Some(database) if is_uuid(&part_of.entry_id.to_ascii_lowercase()) => {
                let part_of = part_of.clone();
                database
                    .with_tenant(&tenant.clone(), &TxOptions::on_request(), |db| async move {
                        let rows = db
                            .query(
                                "SELECT 1 FROM activity_log WHERE account_id = tenancy.account_id() AND id = $1::uuid AND action = $2
              AND principal_kind = $3 AND principal_id = $4 AND sub_account_id IS NOT DISTINCT FROM $5::uuid",
                                params![part_of.entry_id.as_str(), part_of.tool.as_str(), tenant.principal.kind.as_str(), tenant.principal.id.as_str(), tenant.sub_account_id.clone()],
                            )
                            .await?;
                        Ok(!rows.is_empty())
                    })
                    .await?
            }
            _ => false,
        };
        if !found {
            return Err(forbidden(format!("This call says it is part of {}, and no such call of yours is recorded.", part_of.tool)).into());
        }
        Ok(())
    }

    pub(crate) fn direct_tenant(tool: &Tool, tenant: &TenantContext) -> TenantContext {
        if tenant.principal.kind == PrincipalKind::Operator && tenant.sub_account_id.is_some() && OPERATOR_OWN_MODULES.contains(&tool.permission.module) {
            let mut out = tenant.clone();
            out.sub_account_id = None;
            return out;
        }
        tenant.clone()
    }

    pub(crate) fn prepare(&self, name: &str, raw_input: &Value, call: &CallOptions, origin: Origin) -> Result<Prepared, Fail> {
        let tool = self.0.registry.get(name);
        let via = origin.via.clone();
        let kind_in = call.tenant.principal.kind;
        let staff = call.tenant.staff_mcp;
        let Some(tool) = tool.filter(|tool| {
            if staff {
                return tool.operator_own && tool.action_class == ActionClass::Read && tool.permission.module == "cloud" && match via.as_slice() {
                    [] => READS.contains(&tool.name),
                    [outer] => READS.contains(&outer.as_str()) && tool.nested_in.as_ref().is_some_and(|names| names.contains(&outer.as_str())),
                    _ => false,
                };
            }
            !(via.is_empty() && answers_as_missing(tool, Some(kind_in)))
        }) else {
            return Err(self.unknown_tool_for(name, kind_in).into());
        };
        if let Some(limited) = &call.tenant.limited_to {
            if via.is_empty() && (!limited.tools.iter().any(|t| t == tool.name) || tool.limited_object.is_none()) {
                parse_input(&tool, raw_input)?;
                return Err(not_found().into());
            }
        }
        let tenant = if via.is_empty() { Self::direct_tenant(&tool, &call.tenant) } else { call.tenant.clone() };
        if tool.ingress.is_some() && origin.event_id.is_none() {
            return Err(unauthenticated().into());
        }
        if tenant.principal.kind == PrincipalKind::Provider && origin.event_id.is_none() && via.is_empty() {
            return Err(forbidden("Provider events arrive signed, through receive() only.").into());
        }
        if let Exposure::ClosedTo { surfaces, reason } = &tool.exposure {
            if surfaces.contains(&call.surface) {
                return Err(ToolError::new(ErrorCode::ClosedToSurface, *reason).into());
            }
        }
        let as_platform = origin.platform && !via.is_empty() && tenant.principal.kind == PrincipalKind::System;
        if tenant.principal.kind == PrincipalKind::System && !tool.principals.contains(&PrincipalKind::System) && !as_platform {
            return Err(forbidden("Platform jobs do not call tools.").into());
        }
        let job = if via.is_empty() { call.job.clone() } else { None };
        if let Some(nested_in) = &tool.nested_in {
            let mut names: Vec<&str> = vec![via.last().map_or("", String::as_str)];
            names.extend(origin.part_of.iter().map(String::as_str));
            let inside = !via.is_empty() && !origin.chosen && names.iter().any(|n| nested_in.contains(n));
            if !inside && !job.as_ref().is_some_and(|job| nested_in.contains(&job.started_by.as_str())) {
                parse_input(&tool, raw_input)?;
                return Err(not_found().into());
            }
        }
        let part_of_outer = origin.checked_as.is_some() && !via.is_empty();
        let in_created = origin.in_created_account && !via.is_empty();
        if !staff && !part_of_outer && !as_platform && !in_created && !may_call(&tool, tenant.principal.kind, !via.is_empty()) {
            return Err(forbidden(format!("{} may not call {}.", describe_principal(tenant.principal.kind), tool.name)).into());
        }
        if tool.scope == ToolScope::SubAccount && tenant.sub_account_id.is_none() {
            return Err(ToolError::invalid(needs_sub_account(tool.name, tenant.principal.kind)).into());
        }
        if tool.scope == ToolScope::Account && tenant.sub_account_id.is_some() {
            let mut error = forbidden(format!("{} is an Account-level action; a Sub-account session cannot take it.", tool.name));
            error.next = tool.from_sub_account.map(str::to_owned);
            return Err(error.into());
        }
        let input = parse_input(&tool, raw_input)?;
        let internal = madops_base_schema::internal_given(&tool.input, Some(raw_input), |named| {
            tenant.principal.kind == PrincipalKind::System || via.iter().any(|caller| named.contains(caller))
        })
        .map(|field| FieldProblem::new(field.path, field.message));
        let mut performs: Vec<(Arc<Tool>, Value)> = Vec::new();
        if let Some(performs_of) = &tool.performs {
            for action in performs_of(&input) {
                let Some(inner) = self.0.registry.get(&action.tool) else {
                    return Err(Error::other(format!("{} performs {}, which is not registered", tool.name, action.tool)).into());
                };
                let given = if action.input.is_null() { Value::Object(Map::new()) } else { action.input.clone() };
                let Ok(parsed) = inner.input.parse(&given) else {
                    return Err(Error::other(format!("{} performs {} with an input it does not take", tool.name, action.tool)).into());
                };
                performs.push((inner, parsed));
            }
        }
        let mut needs = tool.needs_of(&input);
        for (action, action_input) in &performs {
            needs.extend(action.needs_of(action_input));
        }
        for (action, _) in &performs {
            if !as_platform && !may_call(action, tenant.principal.kind, !via.is_empty()) {
                return Err(forbidden(format!("{} may not call {}, which {} would do.", describe_principal(tenant.principal.kind), action.name, tool.name)).into());
            }
        }
        let through_code = if via.is_empty() { tool.for_code.as_ref().map(|f| f(&input)) } else { origin.through_code.clone() };
        let agent = INTERNAL_AGENTS.contains(&tenant.principal.kind) || through_code.is_some();
        let sensitive_for = |one: &Tool, given: &Value| match &one.sensitive {
            None => false,
            Some(s) => one.is_sensitive(given) && (!s.agents_only || agent) && !(s.agents_at_run_time && agent),
        };
        let sensitive_one: Option<Arc<Tool>> = if part_of_outer {
            None
        } else if sensitive_for(&tool, &input) {
            Some(tool.clone())
        } else {
            performs.iter().find(|(t, i)| sensitive_for(t, i)).map(|(t, _)| t.clone())
        };
        let known = if part_of_outer { None } else { call.sensitive.clone() };
        let sensitive = sensitive_one.is_some() || known.is_some();
        let sensitive_kind = known.as_ref().map(|k| k.0).or_else(|| sensitive_one.as_ref().and_then(|t| t.sensitive.as_ref().map(|s| s.kind)));
        let cost_estimate = tool.spends.as_ref().map(|spends| (spends.estimate)(&input, origin.guide.as_ref().map(|g| &g.price)));
        let visitor_may_call = origin.visitor_may_call && !via.is_empty();
        let mut prepared = Prepared {
            tool: tool.clone(),
            live: Arc::new(Mutex::new(Live { tenant: tenant.clone(), took: Vec::new(), refused_by: Vec::new(), claims: Claims::default(), created_from: None, signed_in_from: None, held_by: None, at_once: false })),
            visitor_field_keys: if !via.is_empty() && ["contacts.update", "contacts.upsert"].contains(&name) && call.visitor_field_keys.as_ref().is_some_and(|k| !k.is_empty()) { call.visitor_field_keys.clone() } else { None },
            our_prices: call.our_prices,
            as_of: call.as_of,
            on_side: call.on_side,
            retained_export: if call.read_export_page { Some(None) } else { None },
            detached: origin.detached && !via.is_empty(),
            surface: call.surface,
            input,
            sensitive,
            sensitive_kind,
            sensitive_count: None,
            sensitive_reason: known.as_ref().map(|k| k.1.clone()),
            sensitive_covers: None,
            for_approval: None,
            cost_estimate,
            guide: origin.guide.clone(),
            cost_later: false,
            approval_id: call.approval_id.clone(),
            run_approvals: call.run_approvals.clone(),
            client_address: call.client_address.clone(),
            client_place: call.client_place.clone(),
            visitor_page: if via.is_empty() { call.visitor_page.clone() } else { None },
            client_agent: call.client_agent.clone(),
            origin: if via.is_empty() { call.origin.clone() } else { None },
            operation: None,
            bad_operation_id: None,
            via: via.clone(),
            visitor_may_call,
            platform: as_platform,
            performs,
            needs,
            internal,
            checked_as: if !via.is_empty() { origin.checked_as.clone() } else { None },
            part_of: if !via.is_empty() { origin.part_of.clone() } else { Vec::new() },
            chosen: !via.is_empty() && origin.chosen,
            authority: if !via.is_empty() { origin.authority.clone() } else { None },
            elsewhere: false,
            covered: false,
            auto: call.auto && via.is_empty() && tenant.principal.kind == PrincipalKind::InAppAssistant,
            in_auto_mode: call.auto,
            asks_person: false,
            confirmed: call.confirmed,
            approved_with_outer: false,
            job: job.clone().filter(|_| tool.changes()),
            started_with: if via.is_empty() { call.started_with.clone().or_else(|| job.as_ref().map(|job| job.started_by.clone())) } else { origin.started_with.clone() },
            wallet_refused: None,
            held_to_rights_now: job.is_some() || call.started_with.is_some() || origin.held_to_rights_now,
            under_grant: if !via.is_empty() { origin.under_grant.clone() } else { None },
            through_code,
            answers_code: false,
            runs_again: false,
            code_scopes: if !via.is_empty() { origin.code_scopes.clone() } else { None },
            held_to: if !via.is_empty() { origin.held_to.clone() } else { None },
            hands_back: false,
            in_created_account: in_created,
            refused_to: None,
            copy: next_copy(),
        };
        if !tool.changes() {
            return Ok(prepared);
        }
        if let Some(event_id) = &origin.event_id {
            let created_at = self.now();
            let id = format!("event:{}", &hash_input("event", &Value::String(event_id.clone()))[..40]);
            prepared.operation = Some(Operation {
                key: operation_key(&tenant, &id),
                id,
                derived: false,
                input_hash: hash_input(tool.name, &serde_json::json!({ "event": event_id })),
                created_at,
                expires_at: created_at + INGRESS_OPERATION_TTL_MS,
                holder: uuid::Uuid::new_v4().to_string(),
            });
            return Ok(prepared);
        }
        let given = call.operation_id.as_ref().filter(|v| !v.is_null());
        if let Some(given) = given {
            if !given.as_str().is_some_and(is_valid_operation_id) {
                prepared.bad_operation_id = Some(
                    ToolError::invalid("operation_id must be 8 to 128 letters, digits, dots, colons, dashes or underscores.").with_field("operation_id", "Not a valid operation id."),
                );
                return Ok(prepared);
            }
        }
        let (id, derived) = match given.and_then(Value::as_str) {
            Some(id) => (id.to_owned(), false),
            None if tool.action_class == ActionClass::Irreversible && derives_operation_id(call.surface.as_str(), tenant.principal.kind.as_str()) => {
                (derive_operation_id(&tenant, tool.name, &prepared.input), true)
            }
            None => (uuidv7(self.now()), false),
        };
        let created_at = self.now();
        prepared.operation = Some(Operation {
            key: operation_key(&tenant, &id),
            input_hash: hash_input(tool.name, if derived { &prepared.input } else { raw_input }),
            id,
            derived,
            created_at,
            expires_at: created_at + if derived { DERIVED_OPERATION_TTL_MS } else { OPERATION_TTL_MS },
            holder: uuid::Uuid::new_v4().to_string(),
        });
        Ok(prepared)
    }

    pub(crate) fn checked_tool(call: &Prepared) -> CheckedTool {
        let tool = &call.tool;
        let own = call.checked_as.is_none() && call.authority.is_none();
        CheckedTool {
            name: call.checked_as.as_ref().map_or_else(|| tool.name.to_owned(), |c| c.name.clone()),
            invoked_name: call.checked_as.as_ref().filter(|c| c.name != tool.name).map(|_| tool.name.to_owned()),
            permission: Some(Right::from(call.own_permission())),
            action_class: Some(tool.action_class),
            ingress: tool.ingress.is_some(),
            history: call.checked_as.as_ref().map_or(tool.history, |c| c.history),
            purges: tool.purges,
            settles: tool.settles,
            app_own: tool.app_own && own,
            caller_own: tool.caller_own && own,
            signs_in: tool.signs_in && own,
            any_role: tool.any_role && own,
            lists_places: tool.lists_places && own,
            reports_on_places: tool.reports_on_places && own,
            for_agencies: tool.for_agencies && call.via.is_empty(),
            operator_own: tool.operator_own && own,
            owner: tool.owner,
            visitor_own_object: tool.visitor.as_ref().is_some_and(|v| v.own_object) && call.via.is_empty(),
            visitor_proves: tool.visitor.as_ref().is_some_and(|v| v.proves.is_some()) && call.via.is_empty(),
            part_of: if tool.action_class == ActionClass::Read && !call.part_of.is_empty() { Some(call.part_of.clone()) } else { None },
        }
    }

    pub(crate) fn checked_tool_of(tool: &Tool) -> CheckedTool {
        CheckedTool {
            name: tool.name.to_owned(),
            invoked_name: None,
            permission: Some(Right::from(tool.permission)),
            action_class: Some(tool.action_class),
            ingress: tool.ingress.is_some(),
            history: tool.history,
            purges: tool.purges,
            settles: tool.settles,
            app_own: tool.app_own,
            caller_own: tool.caller_own,
            signs_in: tool.signs_in,
            any_role: tool.any_role,
            lists_places: tool.lists_places,
            reports_on_places: tool.reports_on_places,
            for_agencies: tool.for_agencies,
            operator_own: tool.operator_own,
            owner: tool.owner,
            visitor_own_object: tool.visitor.as_ref().is_some_and(|v| v.own_object),
            visitor_proves: tool.visitor.as_ref().is_some_and(|v| v.proves.is_some()),
            part_of: None,
        }
    }

    fn switches_of(call: &Prepared) -> Option<(String, String)> {
        let tenant = call.tenant();
        let here = tenant.sub_account_id.clone()?;
        let authority = call.authority.as_ref()?;
        if authority.tenant.sub_account_id.is_some() {
            return None;
        }
        Some((here, call.checked_as.as_ref().map_or(call.tool.permission.module, |c| c.permission.module).to_owned()))
    }

    fn takes_of(call: &Prepared) -> Option<Vec<(String, RoleAction)>> {
        let own = call.own_permission();
        let mut takes: Vec<(String, RoleAction)> = Vec::new();
        let rights = call
            .performs
            .iter()
            .map(|(t, _)| (t.permission.module.to_owned(), t.permission.action))
            .chain(call.needs.iter().map(|(m, a, _)| (m.clone(), *a)))
            .chain(call.took());
        for (module, action) in rights {
            if (module != own.module || action != own.action) && !takes.iter().any(|(m, a)| *m == module && *a == action) {
                takes.push((module, action));
            }
        }
        if takes.is_empty() { None } else { Some(takes) }
    }

    pub(crate) fn asked_by(call: &Prepared, reason: &str) -> Asked {
        let own = call.own_permission();
        let mut rights = vec![(own.module.to_owned(), own.action)];
        rights.extend(Self::takes_of(call).unwrap_or_default());
        Asked { kind: call.sensitive_kind, reason: reason.to_owned(), count: call.sensitive_count, cost: call.cost_estimate.clone(), rights }
    }

    fn undeclared_nested(&self, call: &Prepared) -> Option<Error> {
        if self.0.undeclared_writes != Strictness::Fail || call.via.is_empty() || !call.tool.changes() {
            return None;
        }
        if call.checked_as.is_some() || call.authority.is_some() || call.platform || call.visitor_may_call {
            return None;
        }
        if matches!(call.tenant().principal.kind, PrincipalKind::Provider | PrincipalKind::Visitor | PrincipalKind::System) {
            return None;
        }
        let outer = self.0.registry.get(call.via.last()?)?;
        if outer.calls_as_own(call.tool.name) || outer.includes(call.tool.name) {
            return None;
        }
        Some(Error::other(format!(
            "{} calls {}, which the permission check refused or sent to a person, but neither includes it (part of itself) nor lists it in calls (its own action); say which.",
            outer.name, call.tool.name
        )))
    }

    pub(crate) fn within_code_scopes(call: &Prepared, name: &str, module: &str, action: RoleAction) -> Result<(), ToolError> {
        if call.via.is_empty() && call.code_scopes.is_none() {
            return Ok(());
        }
        if call.code_scopes.as_ref().is_some_and(|scopes| scopes.iter().any(|s| *s == format!("{module}.{}", action.as_str()))) {
            return Ok(());
        }
        Err(forbidden(format!("The script may not call {name}: it is outside the script's approved scopes.")))
    }

    fn code_may_call(call: &Prepared) -> Result<(), ToolError> {
        if call.via.is_empty() {
            return Ok(());
        }
        if matches!(call.tool.calls, Some(Calls::Any)) {
            return Err(forbidden(format!(
                "{} runs whatever tool it is asked for, which code acting for a person may never call: call that tool itself, within the code's scopes.",
                call.tool.name
            )));
        }
        let own = call.own_permission();
        Self::within_code_scopes(call, call.tool.name, own.module, own.action)
    }

    fn own_session(call: &Prepared, grant_id: Option<&str>) -> bool {
        let tenant = call.tenant();
        tenant.principal.kind == PrincipalKind::User
            && tenant.principal.on_behalf_of.is_none()
            && call.through_code.is_none()
            && call.via.is_empty()
            && grant_id.is_none()
            && call.under_grant.is_none()
            && OWN_SESSION_SURFACES.contains(&call.surface)
    }

    pub(crate) async fn check(&self, call: &mut Prepared, db: Option<&Db>, rows: Option<Arc<Memo>>, parent: Option<&Recorder>) -> Result<Allowed, Fail> {
        let tool = call.tool.clone();
        let tenant = call.tenant();
        let sensitive = call.sensitive && !call.covered;
        lock(&call.live).at_once = false;
        let approval_id = if call.covered { None } else { call.approval_id.clone() };
        let cost_estimate = if call.covered { None } else { call.cost_estimate.clone() };
        let mut request = PermissionRequest::new(call.authority.as_ref().map_or_else(|| tenant.clone(), |a| a.tenant.clone()), call.surface, Self::checked_tool(call));
        request.switches_in = Self::switches_of(call);
        request.input = call.input.clone();
        request.sensitive = sensitive;
        if sensitive {
            request.sensitive_kind = call.sensitive_kind;
            request.count = call.sensitive_count;
            request.reason = call.sensitive_reason.clone();
            request.covers = call.sensitive_covers.clone();
            request.takes = Self::takes_of(call);
        }
        request.for_approval = call.for_approval.clone();
        request.within_hold = self.within_hold(call, cost_estimate.is_some(), parent);
        request.cost_estimate = cost_estimate;
        request.approval_id = approval_id.clone();
        request.operation_id = call.operation.as_ref().map(|o| o.id.clone());
        request.started_with = call.started_with.clone();
        request.db = db.cloned();
        request.rows = rows;
        request.via = if call.via.is_empty() { None } else { Some(call.via.clone()) };
        request.visitor_may_call = call.visitor_may_call;
        request.queued = call.held_to_rights_now;
        request.under_grant = call.under_grant.clone();
        request.through_code = call.through_code.clone();
        request.in_created_account = call.in_created_account;
        request.auto = call.auto;
        request.asks_person = call.asks_person;
        let decision = self.decide(call, &request).await?;
        let not_found_denial = matches!(&decision, PermissionDecision::Deny { as_: Some(madops_base_core::permission::DenyAs::NotFound), .. });
        if !decision.is_allow() && !not_found_denial {
            if let Some(bug) = self.undeclared_nested(call) {
                return Err(bug.into());
            }
        }
        let (visibility, replay_only, grant_id, agent_grant, spends) = match decision {
            PermissionDecision::Deny { reason, as_, standing } => {
                if as_ == Some(madops_base_core::permission::DenyAs::NotFound) {
                    let app = tenant.principal.kind == PrincipalKind::App;
                    return Err(match &tenant.sub_account_id {
                        Some(_) if app => ToolError::not_found(madops_base_core::error::NO_SUCH_SUB_ACCOUNT),
                        None if app => ToolError::not_found("This key works in chosen Sub-accounts only; name one in Sub-Account-Id (--sub-account in the command line)."),
                        _ => not_found(),
                    }
                    .into());
                }
                let mut error = forbidden(reason);
                error.standing = standing;
                return Err(error.into());
            }
            PermissionDecision::ApprovalRequired { approval_id, url, reason, kind } => {
                let mut error = ToolError::new(ErrorCode::ApprovalRequired, reason);
                error.approval = Some(madops_base_core::error::ApprovalRef { id: approval_id, url, kind: kind.or(call.sensitive_kind) });
                return Err(Fail::ApprovalRequired(error));
            }
            PermissionDecision::Allow { visibility, replay_only, grant_id, agent_grant, spends } => (visibility, replay_only, grant_id, agent_grant, spends),
        };
        if let Some(credential) = crate::bearer::credential_of(&tool) {
            if call.through_code.is_some() && tool.own_code_credential.as_ref().map(|f| f(&call.input)) != call.through_code {
                return Err(forbidden(format!("{} answers {credential}, which code acting for a person is never given.", tool.name)).into());
            }
        }
        if call.through_code.is_some() {
            Self::code_may_call(call)?;
        }
        if let Some(what) = tool.changes_sign_in {
            if !Self::own_session(call, grant_id.as_deref()) {
                return Err(forbidden(format!("{} changes {what}, which only that person may change, themself, signed in to their own session.", tool.name)).into());
            }
        }
        lock(&call.live).at_once = sensitive && approval_id.is_none();
        if sensitive && call.through_code.is_some() && !INTERNAL_AGENTS.contains(&tenant.principal.kind) && approval_id.is_none() {
            return Err(forbidden(format!("{} is a sensitive action and needs a person's approval.", tool.name)).into());
        }
        for (action, action_input) in &call.performs {
            if call.through_code.is_some() {
                Self::within_code_scopes(call, action.name, action.permission.module, action.permission.action)?;
            }
            let checked = CheckedTool {
                name: action.name.to_owned(),
                permission: Some(Right::from(action.permission)),
                action_class: Some(action.action_class),
                owner: action.owner,
                history: action.history,
                ..CheckedTool::default()
            };
            let mut inner = PermissionRequest::new(tenant.clone(), call.surface, checked);
            inner.input = action_input.clone();
            inner.operation_id = call.operation.as_ref().map(|o| o.id.clone());
            inner.db = db.cloned();
            let mut via = call.via.clone();
            via.push(tool.name.to_owned());
            inner.via = Some(via);
            inner.queued = call.held_to_rights_now;
            match self.decide(call, &inner).await? {
                PermissionDecision::Deny { as_: Some(madops_base_core::permission::DenyAs::NotFound), .. } => return Err(not_found().into()),
                PermissionDecision::Deny { reason, .. } => return Err(forbidden(reason).into()),
                PermissionDecision::ApprovalRequired { .. } => {
                    return Err(forbidden(format!("{} would take {}'s action, which needs a person's approval; ask for {} with it.", tool.name, action.name, tool.name)).into());
                }
                PermissionDecision::Allow { .. } => {}
            }
        }
        if let Some(bad) = &call.bad_operation_id {
            return Err(bad.clone().into());
        }
        if let (Some(grant), Some(db)) = (&agent_grant, db) {
            if tenant.staff_mcp {
                if call.via.is_empty() {
                    let tx = db.query_opt("SELECT pg_backend_pid() AS pid, pg_current_xact_id()::text AS xid", &[]).await?.ok_or_else(|| Error::other("Missing transaction"))?;
                    let database = self.database().ok_or_else(|| Error::other("Missing database"))?;
                    Database::borrow(&database.migrator).await?.execute(
                        "INSERT INTO tenancy.grant_claims (backend, xact, claim)
                         VALUES ($1::integer, $2::xid8, jsonb_build_object('cloud', $3::text, 'operator', $4::text))
                         ON CONFLICT (backend) DO UPDATE SET xact = excluded.xact, claim = excluded.claim",
                        params![tx.string("pid"), tx.string("xid"), grant.id.as_str(), tenant.principal.on_behalf_of.clone()],
                    ).await?;
                }
            } else if call.authority.is_none() && grant.id == tenant.principal.id {
                let claim = Claim::Grant { id: grant.id.clone(), tools: grant.tools.clone() };
                claim.apply(db).await?;
                lock(&call.live).claims.grant = Some(claim);
            }
        }
        if let Some(db) = db {
            if (call.checked_as.is_some() || call.started_with.is_some()) && call.authority.is_none() {
                let claim = Claim::Included(call.listed_as());
                claim.apply(db).await?;
                lock(&call.live).claims.included = Some(claim);
            }
        }
        if tool.action_class != ActionClass::Read {
            if let Some(db) = db {
                let claim = Claim::Call(tool.name.to_owned());
                claim.apply(db).await?;
                lock(&call.live).claims.call = Some(claim);
            }
        }
        let grant_id = grant_id.or_else(|| call.under_grant.clone());
        Ok(Allowed { visibility: visibility.unwrap_or_else(madops_base_core::visibility::sees_nothing), replay_only, grant_id, spends })
    }

    pub(crate) fn perform<'a>(&'a self, call: Prepared, scope: &'a Arc<Scope>, parent: Option<&'a Recorder>) -> BoxFuture<'a, Result<CallResult, Fail>> {
        async move {
            let live = call.live.clone();
            let done = self.perform_as_asked(call, scope, parent).await;
            done.map_err(|error| Self::name_the_refuser(&live, error))
        }
        .boxed()
    }

    fn perform_as_asked<'a>(&'a self, call: Prepared, scope: &'a Arc<Scope>, parent: Option<&'a Recorder>) -> BoxFuture<'a, Result<CallResult, Fail>> {
        async move {
            let top = call.via.is_empty();
            if top {
                *lock(&scope.started) = Some(call.clone());
                *lock(&scope.asked) = None;
                scope.set_whole(false);
                *lock(&scope.counted) = BTreeMap::new();
            }
            if call.operation.is_none() {
                return self.perform_once(call, scope, parent).await;
            }
            let db = scope.db().cloned();
            let savepoint = if top { "sensitive_at_run_time".to_owned() } else { format!("sensitive_{}", scope.next_savepoint()) };
            if let Some(db) = &db {
                db.batch(&format!("SAVEPOINT {savepoint}")).await?;
            }
            let roll_back = |db: Option<Db>, savepoint: String| async move {
                if let Some(db) = db {
                    db.batch(&format!("ROLLBACK TO SAVEPOINT {savepoint}")).await?;
                }
                Ok::<(), Fail>(())
            };
            let error = match self.perform_once(call.clone(), scope, parent).await {
                Ok(result) => return Ok(result),
                Err(error) => error,
            };
            if let Fail::Error(Error::CostKnown(cost)) = &error {
                if cost.amount_micros > call.cost_estimate.as_ref().map_or(-1, |c| c.amount_micros) {
                    roll_back(db.clone(), savepoint.clone()).await?;
                    let mut again = call.copied();
                    again.cost_estimate = Some(cost.clone());
                    return self.perform(again, scope, parent).await;
                }
            }
            let asked = if top { lock(&scope.asked).take() } else { None };
            if let (Some(asked), false, Fail::Error(Error::Tool(tool_error)) | Fail::ApprovalRequired(tool_error)) = (&asked, call.sensitive && !call.at_once(), &error) {
                if tool_error.code == ErrorCode::ApprovalRequired {
                    roll_back(db.clone(), savepoint.clone()).await?;
                    {
                        let mut live = lock(&call.live);
                        for right in &asked.rights {
                            if !live.took.iter().any(|t| t == right) {
                                live.took.push(right.clone());
                            }
                        }
                    }
                    let mut again = call.copied();
                    again.sensitive = true;
                    if asked.kind.is_some() {
                        again.sensitive_kind = asked.kind;
                    }
                    again.sensitive_reason = Some(asked.reason.clone());
                    again.asks_person = true;
                    if asked.count.is_some() {
                        again.sensitive_count = asked.count;
                    }
                    again.cost_estimate = call.cost_estimate.clone().or_else(|| asked.cost.clone());
                    return boxed(|| self.perform_again(again, scope, parent, db.as_ref(), &savepoint)).await;
                }
            }
            let past = crate::spending::past_of_fail(scope, &error);
            let Fail::Error(Error::NeedsPerson(needs)) = &error else { return Err(error) };
            if call.sensitive && past.is_none() && (!call.at_once() || Some(needs.kind) == call.sensitive_kind) {
                return Err(error);
            }
            let outer_tally = parent.and_then(|parent| parent.spending().tally.clone());
            if (call.checked_as.is_some() && !call.via.is_empty()) || past.as_ref().zip(outer_tally).is_some_and(|(past, outer)| past.tally.same(&outer)) {
                return Err(error);
            }
            roll_back(db.clone(), savepoint.clone()).await?;
            let NeedsPerson { kind, message, count, cost, later } = needs.clone();
            let mut again = call.copied();
            again.sensitive = true;
            if !(past.is_some() && call.sensitive) {
                again.sensitive_kind = Some(kind);
            }
            again.sensitive_reason = Some(message);
            if count.is_some() {
                again.sensitive_count = count;
            }
            if let Some(cost) = cost {
                again.cost_estimate = Some(cost);
                if later {
                    again.cost_later = true;
                }
            }
            if let Some(covers) = past.as_ref().and_then(|past| past.covers()) {
                again.sensitive_covers = Some(covers);
            }
            boxed(|| self.perform_again(again, scope, parent, db.as_ref(), &savepoint)).await
        }
        .boxed()
    }

    async fn perform_again(&self, rerun: Prepared, scope: &Arc<Scope>, parent: Option<&Recorder>, db: Option<&Db>, savepoint: &str) -> Result<CallResult, Fail> {
        let error = match self.perform_once(rerun.clone(), scope, parent).await {
            Ok(result) => return Ok(result),
            Err(error) => error,
        };
        let past = crate::spending::past_of_fail(scope, &error);
        let needs = match (&past, &error) {
            (Some(past), _) => past.needs.clone(),
            (None, Fail::Error(Error::NeedsPerson(needs))) if rerun.at_once() && Some(needs.kind) != rerun.sensitive_kind => needs.clone(),
            _ => return Err(error),
        };
        if let Some(db) = db {
            db.batch(&format!("ROLLBACK TO SAVEPOINT {savepoint}")).await?;
        }
        let mut again = rerun.copied();
        again.sensitive = true;
        if past.is_none() {
            again.sensitive_kind = Some(needs.kind);
            again.sensitive_count = needs.count.or(again.sensitive_count);
        }
        again.sensitive_reason = Some(needs.message);
        if let Some(cost) = needs.cost {
            again.cost_estimate = Some(cost);
        }
        if let Some(covers) = past.and_then(|past| past.covers()) {
            again.sensitive_covers = Some(covers);
        }
        self.perform_once(again, scope, parent).await
    }

    async fn refuse_conflict(&self, call: &mut Prepared, db: Option<&Db>) -> Result<(), Fail> {
        let finds = self.0.operations.finds();
        if call.retained_export.is_some() && (!exports_in_bulk(&call.tool) || call.operation.as_ref().is_none_or(|o| o.derived) || !finds) {
            return Err(missing_export().into());
        }
        let Some(operation) = call.operation.clone() else { return Ok(()) };
        if !finds {
            return Ok(());
        }
        let existing = self.0.operations.find(&operation.key, operation.created_at, db).await?;
        if call.retained_export.is_some() {
            let Some(done) = existing.clone().filter(|e| e.state == OperationState::Done) else { return Err(missing_export().into()) };
            let kept = done.result.clone().unwrap_or(Value::Null);
            let source = kept.as_object().and_then(|k| k.get("exportCall")).and_then(Value::as_object).cloned();
            let derived = match source.as_ref().and_then(|s| s.get("derived")) {
                Some(said) => *said == Value::Bool(true),
                None => done.expires_at - done.created_at == DERIVED_OPERATION_TTL_MS && operation.id == derive_operation_id(&call.tenant(), call.tool.name, &call.input),
            };
            if derived {
                let input_hash = hash_input(call.tool.name, &call.input);
                if let Some(own) = &mut call.operation {
                    own.input_hash = input_hash;
                }
            }
            if let Some(approval) = source.as_ref().and_then(|s| s.get("approvalId")) {
                if *approval != call.approval_id.clone().map_or(Value::Null, Value::String) {
                    return Err(forbidden("Pass the original export approval to read its pages.").into());
                }
            }
            call.retained_export = Some(Some(done));
        }
        let Some(operation) = &call.operation else { return Ok(()) };
        if existing.as_ref().is_some_and(|e| conflicts(e, call.tool.name, operation)) {
            return Err(operation_conflict().into());
        }
        Ok(())
    }

    pub(crate) async fn decide(&self, call: &Prepared, request: &PermissionRequest) -> Result<PermissionDecision, Error> {
        let decision = self.0.permissions.check(request).await?;
        let Some(held) = call.held_to.as_ref().and_then(|held| held.live.as_ref()).filter(|_| decision.is_allow()) else { return Ok(decision) };
        let mut live = PermissionRequest::new(TenantContext { principal: held.principal.clone(), ..request.tenant.clone() }, request.surface, request.tool.clone());
        live.input = request.input.clone();
        live.db = request.db.clone();
        live.via = request.via.clone();
        live.queued = true;
        live.asked = request.asked;
        live.started_with = request.started_with.clone();
        let (ours, theirs) = held.step_tool;
        let step = live.tool.name == ours || (call.tool.name == ours && call.checked_as.as_ref().is_some_and(|outer| outer.name == live.tool.name));
        let part = live.via.as_ref().and_then(|via| via.last()).is_some_and(|outer| outer == ours);
        if let Some(target) = self.0.registry.get(theirs).filter(|target| step || (part && target.includes(&live.tool.name))) {
            live.asked = true;
            live.tool.name = target.name.to_owned();
            if live.tool.permission == Some(Right::from(call.own_permission())) {
                live.tool.permission = Some(Right::from(target.permission));
            }
        }
        for name in live.tool.part_of.iter_mut().flatten().filter(|name| *name == ours) {
            *name = theirs.to_owned();
        }
        Ok(match (decision, self.0.permissions.check(&live).await?) {
            (PermissionDecision::Allow { visibility, replay_only, grant_id, agent_grant, spends }, PermissionDecision::Allow { visibility: theirs, .. }) => {
                let visibility = Some(seen_by_both(visibility.unwrap_or_else(sees_nothing), theirs.unwrap_or_else(sees_nothing)));
                PermissionDecision::Allow { visibility, replay_only, grant_id, agent_grant, spends }
            }
            (_, refused) => {
                if let Some(right) = &request.tool.permission {
                    lock(&call.live).refused_by.push((right.module.clone(), right.action, PUBLISHERS_ROLE));
                }
                refused
            }
        })
    }

    fn own_to_record(call: &Prepared, action: RoleAction) -> bool {
        call.tool.any_kind && (action == RoleAction::View || (action == RoleAction::Edit && call.own_permission().action != RoleAction::View))
    }

    async fn listed(call: &Prepared, db: &Db, module: &str, action: RoleAction) -> Result<bool, Fail> {
        let may = |row: Option<madops_base_core::db::Row>| row.and_then(|r| r.bool("may")) == Some(true);
        if matches!(call.tenant().principal.kind, PrincipalKind::Workflow | PrincipalKind::WorkflowAiStep)
            && !may(db.query_opt("SELECT tenancy.caller_may($1, $2) AS may", params![module, action.as_str()]).await?)
        {
            return Ok(false);
        }
        let Some(tools) = call.held_to.as_ref().and_then(|held| held.tools.as_ref()) else { return Ok(true) };
        Ok(may(db.query_opt("SELECT tenancy.tools_take($1, $2, $3) AS may", params![tools, module, action.as_str()]).await?))
    }

    fn name_the_refuser(live: &Mutex<Live>, error: Fail) -> Fail {
        let Fail::Error(Error::Tool(mut refused)) = error else { return error };
        for (module, action, by) in lock(live).refused_by.iter().filter(|_| refused.code == ErrorCode::Forbidden) {
            let words = madops_base_core::words::right_in_words(module, action.as_str());
            let role = format!("Your Role does not allow you to {words}");
            if refused.message.contains(&role) {
                refused.message = refused.message.replace(&role, &format!("{by} {words}"));
                refused.setup = Some(true);
            }
        }
        Fail::Error(Error::Tool(refused))
    }

    async fn take_needs(&self, call: &Prepared, scope: &Arc<Scope>) -> Result<(), Fail> {
        if call.needs.is_empty() {
            return Ok(());
        }
        let rights: Vec<(String, RoleAction)> = call.needs.iter().map(|(m, a, _)| (m.clone(), *a)).collect();
        let held = self.may_do_all(call, scope, true, false, &rights).await?;
        if let Some((module, action, for_)) = call.needs.iter().enumerate().find(|(at, _)| held.get(*at) != Some(&true)).map(|(_, need)| need) {
            return Err(forbidden(madops_base_core::words::lacks_right(module, action.as_str(), for_)).into());
        }
        Ok(())
    }

    pub(crate) async fn may_do_all(&self, call: &Prepared, scope: &Arc<Scope>, taking: bool, to_record: bool, rights: &[(String, RoleAction)]) -> Result<Vec<bool>, Fail> {
        if rights.is_empty() {
            return Ok(Vec::new());
        }
        if taking && call.through_code.is_some() {
            for (module, action) in rights {
                Self::within_code_scopes(call, call.tool.name, module, *action)?;
            }
        }
        let db = scope.db().cloned();
        let savepoint = format!("may_{}", scope.next_savepoint());
        if let Some(db) = &db {
            db.batch(&format!("SAVEPOINT {savepoint}")).await?;
        }
        let outcome = async {
            let requests: Vec<PermissionRequest> = rights.iter().map(|(module, action)| self.may_request(call, scope, module, *action, taking)).collect();
            let held = call.held_to.as_ref().is_some_and(|held| held.live.is_some());
            let decisions = if !held && requests.len() > 1 && requests.iter().all(|r| r.visitor_may_call == requests[0].visitor_may_call) {
                let tools: Vec<CheckedTool> = requests.iter().map(|r| r.tool.clone()).collect();
                self.0.permissions.check_many(&requests[0], &tools).await?
            } else {
                let mut out = Vec::new();
                for request in &requests {
                    out.push(self.decide(call, request).await?);
                }
                out
            };
            let mut out = Vec::new();
            for (at, (module, action)) in rights.iter().enumerate() {
                let mut allowed = decisions.get(at).is_some_and(PermissionDecision::is_allow);
                let by_workflow = matches!(call.tenant().principal.kind, PrincipalKind::Workflow | PrincipalKind::WorkflowAiStep);
                if !allowed && by_workflow {
                    lock(&call.live).refused_by.push((module.clone(), *action, PUBLISHERS_ROLE));
                }
                if let (true, false, Some(db)) = (allowed, to_record && Self::own_to_record(call, *action), &db) {
                    allowed = Self::listed(call, db, module, *action).await?;
                    if !allowed {
                        let step = call.held_to.as_ref().map_or(call.tenant().principal.kind == PrincipalKind::WorkflowAiStep, |held| held.live.as_ref().is_none_or(|live| live.principal.kind == PrincipalKind::WorkflowAiStep));
                        lock(&call.live).refused_by.push((module.clone(), *action, if step { STEPS_TOOLS } else { PUBLISHERS_TOOLS }));
                    }
                }
                if allowed {
                    let mut live = lock(&call.live);
                    if !live.took.iter().any(|(m, a)| m == module && a == action) {
                        live.took.push((module.clone(), *action));
                    }
                }
                out.push(allowed);
            }
            Ok::<Vec<bool>, Fail>(out)
        }
        .await;
        if let Some(db) = &db {
            db.batch(&format!("ROLLBACK TO SAVEPOINT {savepoint}; RELEASE SAVEPOINT {savepoint}")).await?;
        }
        outcome
    }

    pub(crate) fn may_request(&self, call: &Prepared, scope: &Arc<Scope>, module: &str, action: RoleAction, taking: bool) -> PermissionRequest {
        let tool = &call.tool;
        let action_class = if action == RoleAction::View {
            ActionClass::Read
        } else if tool.action_class == ActionClass::Read {
            ActionClass::Reversible
        } else {
            tool.action_class
        };
        let checked = CheckedTool {
            name: call.checked_as.as_ref().map_or_else(|| tool.name.to_owned(), |c| c.name.clone()),
            permission: Some(Right { module: module.to_owned(), action }),
            action_class: Some(action_class),
            part_of: if action == RoleAction::View && !call.part_of.is_empty() { Some(call.part_of.clone()) } else { None },
            ..CheckedTool::default()
        };
        let mut request = PermissionRequest::new(call.tenant(), call.surface, checked);
        request.input = call.input.clone();
        request.db = scope.db().cloned();
        request.rows = scope.rows();
        request.asked = true;
        request.via = if call.via.is_empty() { None } else { Some(call.via.clone()) };
        request.visitor_may_call = taking && call.visitor_may_call && module == tool.permission.module;
        request.queued = call.held_to_rights_now;
        request.started_with = call.started_with.clone();
        request
    }

    fn perform_once<'a>(&'a self, mut call: Prepared, scope: &'a Arc<Scope>, parent: Option<&'a Recorder>) -> BoxFuture<'a, Result<CallResult, Fail>> {
        async move {
            let db = scope.db().cloned();
            let again = if parent.is_none() { scope.again_for(&call) } else { None };
            if again.is_none() {
                self.refuse_conflict(&mut call, db.as_ref()).await?;
            }
            if call.via.is_empty() {
                let only_reads = db.is_some() && call.operation.is_none() && !leaves_a_line(&call);
                *lock(&scope.rows) = only_reads.then(Arc::default);
            }
            let checked = match &again {
                Some(again) => Ok(again.allowed.clone()),
                None => self.check(&mut call, db.as_ref(), scope.rows(), parent).await,
            };
            let allowed = match checked {
                Ok(allowed) => allowed,
                Err(Fail::ApprovalRequired(body)) => {
                    if call.elsewhere {
                        let mut asked = lock(&scope.asked);
                        if asked.is_none() {
                            *asked = Some(Self::asked_by(&call, &body.message));
                        }
                        return Ok(CallResult::Err(body));
                    }
                    if let Some(approval) = &body.approval {
                        lock(&scope.filed).entry(approval.id.clone()).or_insert_with(|| call.clone());
                    }
                    return Ok(CallResult::Err(body));
                }
                Err(other) => return Err(other),
            };
            let tenant = call.tenant();
            if call.via.is_empty() {
                let whole = (call.sensitive && call.approval_id.is_some() && !allowed.replay_only && approved_by_person(tenant.principal.kind))
                    || (call.job.as_ref().is_some_and(|j| j.approved) && approved_by_person(tenant.principal.kind));
                scope.set_whole(whole);
            }
            if let Some(internal) = &call.internal {
                return Err(ToolError::invalid(internal.message.clone()).with_fields(vec![internal.clone()]).into());
            }
            if again.is_none() {
                self.take_needs(&call, scope).await?;
            }
            if call.tool.scope == ToolScope::Either && tenant.sub_account_id.is_some() {
                refuse_other_places(&call.tool, &tenant, &call.input)?;
            }
            if let (Some(limited), true) = (&tenant.limited_to, call.via.is_empty()) {
                let object = match &call.tool.limited_object {
                    Some(limited_object) => limited_object(call.input.clone(), self.context_of(&call, &allowed, scope, None, true)).await?,
                    None => None,
                };
                if object.as_deref() != Some(limited.object.as_str()) {
                    return Err(not_found().into());
                }
            }
            match call.operation.clone() {
                None => boxed(|| self.read(call, allowed, scope)).await,
                Some(operation) => boxed(|| self.write(call, operation, allowed, scope, parent)).await,
            }
        }
        .boxed()
    }

    fn within_sight(&self, call: &Prepared, visibility: &RecordVisibility, data: Value, replay: bool) -> Result<Value, Fail> {
        if !(call.via.is_empty() || call.answers_code) || visibility.hidden_fields.is_empty() {
            return Ok(data);
        }
        let (found, kept) = crate::bearer::hidden_in_records(&data, &visibility.hidden_fields);
        if found.is_empty() {
            return Ok(data);
        }
        if !replay {
            let bug = format!("{} answered fields its caller's Role hides: {}", call.tool.name, found.join(", "));
            if self.0.hidden_outputs == Strictness::Fail {
                return Err(Error::other(bug).into());
            }
            self.report(&bug, call.tool.name);
        }
        Ok(kept)
    }

    async fn bearer_kept(&self, call: &Prepared, scope: &Arc<Scope>, data: Value) -> Result<Value, Fail> {
        let Some((paths, right)) = &call.tool.bearer else { return Ok(data) };
        if !(call.via.is_empty() || call.answers_code || call.hands_back) {
            return Ok(data);
        }
        if call.through_code.is_none() {
            let took = lock(&call.live).took.len();
            let may = self.may_do_all(call, scope, false, false, &[(call.tool.permission.module.to_owned(), *right)]).await?;
            lock(&call.live).took.truncate(took);
            if may.first() == Some(&true) {
                return Ok(data);
            }
        }
        Ok(without_bearer(&data, paths))
    }

    pub(crate) fn parse_output(tool: &Tool, raw: Value) -> Result<Value, Fail> {
        match tool.output.parse_owned(raw) {
            Ok(parsed) => Ok(parsed),
            Err(issues) => {
                let named: Vec<String> = issues.iter().take(5).map(|issue| {
                    let path = issue.path.iter().map(path_text).collect::<Vec<_>>().join(".");
                    format!("{} {}", if path.is_empty() { "(root)".to_owned() } else { path }, issue.code)
                }).collect();
                let brief = if issues.len() > 5 { format!("{}; and {} more", named.join("; "), issues.len() - 5) } else { named.join("; ") };
                Err(Error::other(format!("{} returned output that does not match its schema: {brief}", tool.name)).into())
            }
        }
    }

    async fn from_origin(&self, call: &Prepared, allowed: &Allowed, scope: &Arc<Scope>) -> Result<(), Fail> {
        let Some(origin) = &call.origin else { return Ok(()) };
        let hosts = match call.tool.visitor.as_ref().and_then(|v| v.allowed_hosts.clone()) {
            Some(allowed_hosts) => allowed_hosts(call.input.clone(), self.context_of(call, allowed, scope, None, true)).await?,
            None => Vec::new(),
        };
        match origin_host(origin) {
            Some(host) if hosts.iter().any(|one| one.to_lowercase() == host) => Ok(()),
            _ => Err(forbidden(format!("{ORIGIN_REFUSED} {origin}.")).into()),
        }
    }

    pub(crate) fn context_of(&self, call: &Prepared, allowed: &Allowed, scope: &Arc<Scope>, recorder: Option<&Recorder>, reads: bool) -> madops_base_core::context::Ctx {
        let activity = match recorder {
            Some(recorder) if !reads => recorder.activity.clone(),
            _ => madops_base_core::context::Activity::reads_nothing(),
        };
        let services = Arc::new(CallServices { rt: self.clone(), call: call.clone(), allowed: allowed.clone(), scope: scope.clone(), recorder: recorder.cloned(), caller: Default::default() });
        madops_base_core::context::Ctx {
            tenant: call.tenant(),
            surface: call.surface,
            operation_id: call.operation.as_ref().map(|o| o.id.clone()),
            cost_estimate: call.cost_estimate.clone(),
            db: Some(scope.db.clone()),
            activity,
            visibility: allowed.visibility.clone(),
            grant_id: allowed.grant_id.clone(),
            approved: call.sensitive || call.approved_with_outer,
            approved_by_person: call.approved_by_person(),
            approval_id: call.approval_id.clone(),
            run_approvals: call.run_approvals.clone(),
            through_code: call.through_code.clone(),
            our_prices: call.our_prices,
            reservation: recorder.filter(|_| !reads).and_then(|recorder| recorder.spending().held.clone()),
            via: call.via.clone(),
            listed_as: call.listed_as(),
            chosen: call.chosen,
            client_address: call.client_address.clone(),
            client_place: call.client_place.clone(),
            visitor_page: call.visitor_page.clone(),
            client_agent: call.client_agent.clone(),
            visitor_field_keys: call.visitor_field_keys.clone(),
            runs_again: scope.runs_again.load(std::sync::atomic::Ordering::SeqCst),
            services,
        }
    }

    async fn read(&self, call: Prepared, allowed: Allowed, scope: &Arc<Scope>) -> Result<CallResult, Fail> {
        if allowed.replay_only {
            return Err(forbidden("This approval was already used.").into());
        }
        let tenant = call.tenant();
        let answers = leaves_a_line(&call);
        if let Some(db) = scope.db() {
            if call.via.is_empty() && !answers {
                db.batch("SET TRANSACTION READ ONLY").await?;
            }
        }
        self.from_origin(&call, &allowed, scope).await?;
        let ctx = self.context_of(&call, &allowed, scope, None, true);
        let answer = madops_base_core::money::guarded((call.tool.handler)(call.input.clone(), ctx)).await?;
        let parsed = Self::parse_output(&call.tool, answer)?;
        let seen = self.within_sight(&call, &allowed.visibility, parsed, false)?;
        let data = self.bearer_kept(&call, scope, seen).await?;
        if answers {
            if let Some(db) = scope.db() {
                append_read(db, &tenant, call.tool.name, call.tool.permission.module, &answered_ids(&data), &without_typed_secrets(&call.tool.input, &call.input)).await?;
            }
        }
        Ok(CallResult::Ok { data, operation: None })
    }

    async fn write(&self, call: Prepared, operation: Operation, allowed: Allowed, scope: &Arc<Scope>, parent: Option<&Recorder>) -> Result<CallResult, Fail> {
        let tool = call.tool.clone();
        let tenant = call.tenant();
        self.from_origin(&call, &allowed, scope).await?;
        let access = if exports_in_bulk(&tool) { Some(access_of(&call, &allowed)) } else { None };
        let db = scope.db().cloned();
        let again = if parent.is_none() { scope.again_for(&call) } else { None };
        if let Some(again) = &again {
            again.kept.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        let claim = match &call.retained_export {
            Some(Some(record)) => ClaimResult::Existing(record.clone()),
            Some(None) => return Err(missing_export().into()),
            None if again.is_some() => ClaimResult::Claimed { took_over: again.as_ref().is_some_and(|again| again.took_over) },
            None => {
                self.0
                    .operations
                    .claim(
                        &operation.key,
                        &OperationClaim {
                            tool: tool.name.to_owned(),
                            input_hash: operation.input_hash.clone(),
                            created_at: operation.created_at,
                            expires_at: operation.expires_at,
                            holder: Some(operation.holder.clone()),
                        },
                        db.as_ref(),
                    )
                    .await?
            }
        };
        let took_over = match claim {
            ClaimResult::Existing(record) => {
                if conflicts(&record, tool.name, &operation) {
                    return Err(operation_conflict().into());
                }
                if record.state == OperationState::Running {
                    return Err(still_running(&record, operation.created_at).into());
                }
                let info = OperationInfo {
                    id: operation.id.clone(),
                    replayed: true,
                    derived: operation.derived,
                    note: if operation.derived { Some(DERIVED_REPLAY_NOTE.to_owned()) } else { None },
                    entry_id: record.entry_id.clone(),
                };
                let stored = record.result.clone().unwrap_or(Value::Null);
                let kept = match &access {
                    None => stored,
                    Some(access) => kept_for(&stored, access)?,
                };
                let saved = open_shown_once(&kept, db.as_ref()).await?;
                let answered = match &tool.answer_replay {
                    Some(replay) => {
                        let ctx = self.context_of(&call, &allowed, scope, None, true);
                        Self::parse_output(&tool, replay(saved, ctx, call.input.clone()).await?)?
                    }
                    None => saved,
                };
                let seen = self.within_sight(&call, &allowed.visibility, answered, true)?;
                let data = self.bearer_kept(&call, scope, seen).await?;
                return Ok(CallResult::Ok { data, operation: Some(info) });
            }
            ClaimResult::Claimed { took_over } => took_over,
        };
        if allowed.replay_only && !took_over {
            return Err(forbidden("This approval was already used.").into());
        }
        if allowed.replay_only && parent.is_none() {
            scope.set_whole(call.sensitive && call.approval_id.is_some() && approved_by_person(tenant.principal.kind));
        }
        let recorder = Recorder::new(parent.map(Recorder::entry_id).or_else(|| call.job.as_ref().map(|j| j.entry_id.clone())), &tool);
        for (module, action, _) in &call.needs {
            recorder.activity.needed(module, *action, tenant.sub_account_id.clone());
        }
        let tally = match &again {
            Some(again) => again.tally.clone(),
            None => self.grant_tally(&call, allowed.spends.as_ref(), parent),
        };
        let put_back = match &again {
            Some(again) => again.put_back.clone(),
            None => tally.as_ref().map(|tally| Arc::new(tally.at())),
        };
        let parent_tally = parent.and_then(|parent| parent.spending().tally.clone());
        let own_tally = tally.as_ref().filter(|tally| !parent_tally.as_ref().is_some_and(|outer| outer.same(tally))).cloned();
        {
            let mut spending = recorder.spending();
            spending.tally = tally.clone();
            if let Some(tally) = &own_tally {
                spending.tallies.push(tally.clone());
            }
            if let Some(again) = &again {
                spending.held = again.held.clone();
                spending.hand_back = Some(again.reserved.iter().cloned().collect());
            }
        }
        let outcome = boxed(|| self.write_body(&call, &allowed, scope, parent, &recorder, put_back.as_ref(), again.as_ref(), took_over)).await;
        boxed(|| async {
            let data = match outcome {
                Ok(data) => data,
                Err(error) => {
                    let (held, reserved, hand_back, refused_here) = {
                        let spending = recorder.spending();
                        (spending.held.clone(), spending.reserved.clone(), spending.hand_back.clone(), spending.refused_here.clone())
                    };
                    let listed: Vec<String> = recorder.spending().wallet_holds.iter().map(|one| one.key.clone()).collect();
                    {
                        let mut spending = recorder.spending();
                        for one in crate::spending::held_by(&tenant, held.as_ref(), &reserved) {
                            if !listed.contains(&one.key) {
                                spending.wallet_holds.push(one);
                            }
                        }
                    }
                    let out = if parent.is_none() { lock(&scope.outside).clone().filter(|out| out.call.same(&call)) } else { None };
                    if let Some(out) = out.filter(|out| out.reruns(&error)) {
                        let kept_holds: Vec<String> = crate::spending::held_by(&tenant, out.held.as_ref(), &out.reserved).into_iter().map(|one| one.key).collect();
                        let wallet_holds: Vec<_> = recorder.spending().wallet_holds.iter().filter(|one| !kept_holds.contains(&one.key)).cloned().collect();
                        self.release_wallet_holds(wallet_holds, tool.name).await;
                        let kept_on_grant: Vec<(String, String)> = out.grant_holds.iter().map(|one| (one.grant_id.clone(), one.key.clone())).collect();
                        let grant_holds: Vec<_> = recorder.spending().grant_holds.iter().filter(|one| !kept_on_grant.contains(&(one.grant_id.clone(), one.key.clone()))).cloned().collect();
                        self.release_grant_holds(grant_holds, tool.name).await;
                        if let Some(then) = &out.tally_then {
                            then.apply();
                        }
                        out.kept.store(true, std::sync::atomic::Ordering::SeqCst);
                        return Err(error);
                    }
                    {
                        let mut spending = recorder.spending();
                        for one in crate::spending::held_by(&tenant, None, &hand_back.map(Vec::from).unwrap_or_default()) {
                            if !listed.contains(&one.key) {
                                spending.wallet_holds.push(one);
                            }
                        }
                    }
                    let wallet_holds = std::mem::take(&mut recorder.spending().wallet_holds);
                    self.release_wallet_holds(wallet_holds, tool.name).await;
                    let grant_holds = std::mem::take(&mut recorder.spending().grant_holds);
                    self.release_grant_holds(grant_holds, tool.name).await;
                    if let Some(put_back) = &put_back {
                        put_back.apply();
                    }
                    let standing = recorder.held().standing.clone();
                    if parent.is_none() {
                        if let Some(standing) = standing {
                            let at = call.tenant();
                            let tool_for = tool.clone();
                            let this = self.clone();
                            lock(&scope.kept).push(Kept {
                                tenant: at.clone(),
                                tool: tool.name.to_owned(),
                                claims: lock(&call.live).claims.all(),
                                write: Box::new(move |db: Db| {
                                    async move { this.append_standing(&db, &at, &tool_for, &standing.entry_id, standing.lines, standing.events).await.map(|_| ()) }.boxed()
                                }),
                            });
                        }
                    }
                    if matches!(&error, Fail::Error(Error::Tool(body)) if body.code == ErrorCode::QuotaExceeded) {
                        let refused = recorder.held().refused.clone();
                        let holds: Vec<_> = held.into_iter().chain(reserved).chain(refused_here).chain(refused).collect();
                        self.hand_on(&call, scope, parent, &tenant.account_id, holds);
                    }
                    self.0.operations.release(&operation.key, db.as_ref()).await?;
                    let approval = error.tool().filter(|e| e.code == ErrorCode::ApprovalRequired).and_then(|e| e.approval.clone());
                    if let (Some(approval), Some(body)) = (approval, error.tool()) {
                        let filer = lock(&scope.filed).get(&approval.id).cloned();
                        if let Some(filer) = filer {
                            return Err(Fail::Propagated(Box::new(filer), body.clone()));
                        }
                    }
                    let past = own_tally.as_ref().and_then(|tally| tally.state().past.clone());
                    if let (Some(past), Fail::Error(Error::Tool(body))) = (past, &error) {
                        if !(body.code == ErrorCode::ApprovalRequired && body.approval.is_some()) {
                            return Err(Error::NeedsPerson(past.needs.clone()).into());
                        }
                    }
                    return Err(error);
                }
            };
            let db = scope.db().cloned();
            let kept = recorder.held().kept;
            let entry_id = if db.is_none() || kept { None } else { Some(recorder.entry_id()) };
            let outer_secret = call.via.iter().any(|name| self.0.registry.get(name).is_some_and(|outer| !secret_paths_of(&outer).is_empty()));
            let created_here = lock(&call.live).created_from.is_some() && data.is_object() && !secret_paths_of(&tool).is_empty();
            let sealed = if created_here {
                without_secrets(&tool, &data)
            } else {
                match seal_shown_once(&tool, &data, db.as_ref(), outer_secret, crate::too_long::most_kept(&call.input)).await {
                    Ok(sealed) => sealed,
                    Err(error) => return Err(crate::too_long::plainly(crate::too_long::refusal(self.0.database.as_ref(), &call.input, error).await).into()),
                }
            };
            let stored = match &access {
                None => sealed,
                Some(access) => serde_json::json!({ ACCESS: access, "exportCall": { "derived": operation.derived, "approvalId": call.approval_id }, "kept": sealed }),
            };
            self.0.operations.complete(&operation.key, &stored, db.as_ref(), entry_id.as_deref(), Some(&operation.holder)).await?;
            if !kept {
                if let Some(parent) = parent {
                    parent.take(&recorder, &tool)?;
                }
            }
            Ok(CallResult::Ok { data, operation: Some(OperationInfo { id: operation.id, replayed: false, derived: operation.derived, note: None, entry_id }) })
        }).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn write_body(
        &self,
        call: &Prepared,
        allowed: &Allowed,
        scope: &Arc<Scope>,
        parent: Option<&Recorder>,
        recorder: &Recorder,
        put_back: Option<&Arc<crate::spending::PutBack>>,
        again: Option<&Arc<Outside>>,
        took_over: bool,
    ) -> Result<Value, Fail> {
        let tool = call.tool.clone();
        let tenant = call.tenant();
        let held = match again {
            Some(_) => recorder.spending().held.clone(),
            None => self.reserve_for(call, recorder).await?,
        };
        recorder.spending().held = held.clone();
        let tally = recorder.spending().tally.clone();
        if let (Some(tally), None) = (&tally, again) {
            let shared = parent.and_then(|parent| parent.spending().tally.clone()).is_some_and(|outer| outer.same(tally));
            if let Some(hold) = self.hold_on_grant(call, scope, tally, held.as_ref(), shared).await? {
                recorder.spending().grant_holds.push(hold);
            }
        }
        if let Some(again) = again {
            recorder.spending().grant_holds.extend(again.grant_holds.iter().cloned());
        }
        if parent.is_none() && scope.detacher().is_some() {
            *lock(&scope.running) = Some(Running { call: call.clone(), allowed: allowed.clone(), took_over, recorder: recorder.clone(), put_back: put_back.cloned() });
        }
        let ctx = self.context_of(call, allowed, scope, Some(recorder), false);
        let answer = match madops_base_core::money::guarded((tool.handler)(call.input.clone(), ctx)).await {
            Ok(answer) => answer,
            Err(error) => return Err(crate::too_long::refusal(self.0.database.as_ref(), &call.input, error).await.into()),
        };
        boxed(|| async {
            let handed = recorder.spending().hand_back.as_mut().map(|hand_back| hand_back.drain(..).collect::<Vec<_>>());
            if let Some(handed) = handed {
                self.release_wallet_holds(crate::spending::held_by(&tenant, None, &handed), tool.name).await;
            }
            let parsed = Self::parse_output(&tool, answer)?;
            let seen = self.within_sight(call, &allowed.visibility, parsed, false)?;
            let data = self.bearer_kept(call, scope, seen).await?;
            if let Some(contract) = tool.refuses_by_contract {
                let _ = contract;
                return Err(Error::other(format!("{} refuses every call by contract (refusesByContract), but its handler answered", tool.name)).into());
            }
            if !recorder.held().kept {
                let refused = recorder.held().refused.clone();
                let reserved = recorder.spending().reserved.clone();
                let outside = call.wallet_refused.as_ref().map(|refusal| madops_base_core::tool::HeldReservation::Refused {
                    reason: refusal.reason.clone(),
                    message: refusal.message.clone(),
                    item: refusal.item.clone(),
                    units: refusal.units,
                    sub_account_id: refusal.sub_account_id.clone(),
                });
                let holds: Vec<_> = held.iter().cloned().chain(reserved).chain(refused).chain(outside).collect();
                for event in crate::spending::wallet_attention(holds.iter(), &tenant.account_id) {
                    recorder.activity.event(event);
                }
            }
            let tenant_now = call.tenant();
            if parent.is_none() && !call.sensitive && (INTERNAL_AGENTS.contains(&tenant_now.principal.kind) || call.through_code.is_some()) {
                let deletes = deletes_in(&recorder.held().lines);
                if deletes > AGENT_BULK_LIMIT {
                    return Err(NeedsPerson {
                        kind: SensitiveKind::BulkDelete,
                        message: format!("This deletes {deletes} items, more than {AGENT_BULK_LIMIT}, so a person must approve it."),
                        count: None,
                        cost: None,
                        later: false,
                    }
                    .into());
                }
            }
            if parent.is_none() {
                let events = recorder.held().events.clone();
                let registry = &self.0.registry;
                let tool_of = |name: &str| registry.get(name).map(|found| madops_base_core::attention::FixTool { action_class: found.action_class, input: found.input.clone() });
                for event in &events {
                    let Some(problem) = madops_base_core::attention::attention_problem(&event.type_, &serde_json::Value::Object(event.data.clone()), Some(&tool_of)) else { continue };
                    let bug = format!("{} raised {} with a Needs attention item that does not fit: {problem}", tool.name, event.type_);
                    if !production() {
                        return Err(Error::other(bug).into());
                    }
                    self.report(&bug, tool.name);
                }
            }
            {
                let mut held = recorder.held();
                if held.nested_kept && held.lines.is_empty() && held.events.is_empty() && held.undone.is_none() && held.calls.is_empty() {
                    held.kept = true;
                }
                let held_by = lock(&call.live).held_by.clone();
                if let (Some(limit), false) = (held_by, held.kept) {
                    return Err(Error::other(format!("{} went on past its attempt limit {limit}: a call it holds records nothing and ends as kept", tool.name)).into());
                }
                if let Some(("journaled", journaled)) = tool.ends_access {
                    if !held.kept && !held.events.iter().any(|e| e.type_ == journaled) {
                        return Err(Error::other(format!("{} ended access without raising {journaled}, which the recovery journal keeps for it", tool.name)).into());
                    }
                }
            }
            {
                let reserved = recorder.spending().reserved.clone();
                let holds = crate::spending::held_by(&tenant, held.as_ref(), &reserved);
                recorder.spending().wallet_holds.extend(holds);
            }
            let kept = recorder.held().kept;
            if kept {
                let wallet_holds = std::mem::take(&mut recorder.spending().wallet_holds);
                self.release_wallet_holds(wallet_holds, tool.name).await;
                let grant_holds = std::mem::take(&mut recorder.spending().grant_holds);
                self.release_grant_holds(grant_holds, tool.name).await;
                if let Some(put_back) = put_back {
                    put_back.apply();
                }
                if parent.is_none() {
                    self.settle_raises(recorder, call, scope.db()).await;
                }
            }
            if kept {
                if let Some(parent) = parent {
                    parent.held().nested_kept = true;
                }
                if recorded_in(&recorder.held()) {
                    return Err(Error::other(format!("{} kept the call but also recorded a change", tool.name)).into());
                }
                let refused = recorder.held().refused.clone();
                let reserved = recorder.spending().reserved.clone();
                let holds: Vec<_> = held.iter().cloned().chain(reserved).chain(refused).collect();
                self.hand_on(call, scope, parent, &tenant.account_id, holds);
            } else if let Some(parent) = parent {
                if let Some(sub) = &tenant.sub_account_id {
                    in_sub_account(&mut recorder.held(), sub, tool.name)?;
                }
                parent.may_take(recorder, &tool)?;
                let moved = std::mem::take(&mut recorder.spending().wallet_holds);
                parent.spending().wallet_holds.extend(moved);
            } else if let Some(db) = scope.db() {
                let action = recorder.action(&tool)?;
                if let Some(undo_of) = &action.undo_of {
                    may_undo(db, undo_of).await?;
                }
                let options = AppendOptions { tenant_entered: true, continues: call.job.as_ref().map(|j| j.entry_id.clone()) };
                append_action(db, &call.tenant(), &action, &options).await?;
            }
            if parent.is_none() && !kept {
                let holds = recorder.spending().wallet_holds.clone();
                self.attempted(tool.name, holds).await?;
                recorder.spending().wallet_holds.clear();
                self.settle_grants(recorder, call).await;
                let tallies = recorder.spending().tallies.clone();
                for one in tallies {
                    let (grant_id, held) = {
                        let state = one.state();
                        (state.spend.grant_id.clone(), state.held)
                    };
                    *lock(&scope.counted).entry(grant_id).or_insert(0) += held;
                }
                if !call.cost_later {
                    self.settle_raises(recorder, call, scope.db()).await;
                }
            }
            Ok(data)
        }).await
    }

    pub(crate) async fn append_standing(
        &self,
        db: &Db,
        tenant: &TenantContext,
        tool: &Tool,
        entry_id: &str,
        lines: Vec<madops_base_core::context::ChangeLine>,
        events: Vec<madops_base_core::context::BusinessEventInput>,
    ) -> Result<&'static str, Error> {
        db.batch("SAVEPOINT standing").await?;
        let action_class = if tool.action_class == ActionClass::Read { ActionClass::Irreversible } else { tool.action_class };
        let input = madops_base_core::outbox::ActionInput {
            action: tool.name.to_owned(),
            action_class: Some(action_class),
            lines,
            events,
            reason: Some("What it changed stands although the call did not finish.".into()),
            entry_id: Some(entry_id.to_owned()),
            undo_of: None,
            needs: Vec::new(),
        };
        match append_action(db, tenant, &input, &AppendOptions { tenant_entered: true, continues: None }).await {
            Ok(_) => {
                db.batch("RELEASE SAVEPOINT standing").await?;
                Ok("logged")
            }
            Err(error) => {
                db.batch("ROLLBACK TO SAVEPOINT standing").await?;
                if error.pg_code() == Some("23505") {
                    return Ok("there");
                }
                Err(error)
            }
        }
    }

    pub(crate) async fn run_kept(&self, kept: Vec<Kept>) {
        let Some(database) = &self.0.database else { return };
        for Kept { tenant, tool, claims, write } in kept {
            let result = database
                .with_tenant(&tenant, &TxOptions::on_request(), |db| async move {
                    for claim in claims {
                        claim.apply(&db).await?;
                    }
                    write(db).await
                })
                .await;
            if let Err(error) = result {
                self.report(&error.to_string(), &tool);
            }
        }
    }

    pub(crate) fn transaction_of(call: &Prepared, request_host: Option<String>) -> TxOptions {
        TxOptions { snapshot: call.operation.is_none() && call.tool.snapshot && call.approval_id.is_none(), on_side: call.on_side, request_host }
    }

    pub(crate) async fn in_transaction_or(&self, call: Prepared, after: Option<BeforeRelease>, refused: Option<&(dyn Fn() -> CallResult + Send + Sync)>) -> Result<CallResult, Fail> {
        let mut call = call;
        let mut reruns = 0;
        madops_base_core::outside::in_turns(&self.0.provider_places, async {
            loop {
                match boxed(|| self.in_one_transaction(call.anew(), after.clone(), refused)).await {
                    Err(fail) if fail.waits_turn() => {
                        if !madops_base_core::outside::wait_turn().await {
                            return Err(fail);
                        }
                    }
                    Err(Fail::Error(error)) if error.conflict() && reruns < crate::outside::RERUNS => {
                        reruns += 1;
                        call.runs_again = true;
                    }
                    done => return done,
                }
            }
        })
        .await
    }

    async fn in_one_transaction(&self, call: Prepared, after: Option<BeforeRelease>, refused: Option<&(dyn Fn() -> CallResult + Send + Sync)>) -> Result<CallResult, Fail> {
        let Some(database) = self.0.database.clone() else {
            let scope = Scope::new(None, Arc::new(Mutex::new(Vec::new())));
            return self.perform(call, &scope, None).await;
        };
        let kept: Arc<Mutex<Vec<Kept>>> = Arc::new(Mutex::new(Vec::new()));
        let tenant = call.tenant();
        let detachable = (call.via.is_empty() || call.detached) && (call.operation.is_some() || !call.tool.changes());
        let outcome = if detachable {
            let after = if call.operation.is_some() { after } else { None };
            boxed(|| self.detachable(&database, call, kept.clone(), after, refused)).await
        } else {
            boxed(|| self.attached(&database, call, kept.clone(), after, refused)).await
        };
        let result = match outcome {
            Err(Fail::Propagated(filer, body)) => {
                let mut filer = *filer;
                let options = TxOptions::on_request();
                let refiled = boxed(|| {
                    database.with_tenant(&tenant, &options, |db| {
                        let this = self.clone();
                        async move {
                            let scope = Scope::new(Some(&db), Arc::new(Mutex::new(Vec::new())));
                            this.refile(&mut filer, body, &scope).await.map_err(Fail::into_error)
                        }
                    })
                }).await;
                refiled.map(CallResult::Err).map_err(Fail::Error)
            }
            other => other,
        };
        let taken: Vec<Kept> = std::mem::take(&mut *lock(&kept));
        if !matches!(&result, Err(fail) if fail.waits_turn()) {
            self.run_kept(taken).await;
        }
        result
    }

    async fn attached(
        &self,
        database: &Database,
        call: Prepared,
        kept: Arc<Mutex<Vec<Kept>>>,
        after: Option<BeforeRelease>,
        refused: Option<&(dyn Fn() -> CallResult + Send + Sync)>,
    ) -> Result<CallResult, Fail> {
        let options = Self::transaction_of(&call, madops_base_core::db::request_host());
        let db = match crate::outside::open_transaction(database, &call.tenant(), &options).await {
            Ok(db) => db,
            Err(error) => return boxed(|| self.not_entered(call, error, refused)).await,
        };
        let scope = Scope::new(Some(&db), kept);
        scope.runs_again.store(call.runs_again, std::sync::atomic::Ordering::SeqCst);
        let writes = call.operation.is_some();
        let outcome = async {
            let result = self.perform(call.clone(), &scope, None).await?;
            if let (CallResult::Ok { data, .. }, Some(after), true) = (&result, &after, writes) {
                let counted = lock(&scope.counted).clone();
                after(db.clone(), data.clone(), counted).await?;
            }
            Ok::<CallResult, Fail>(result)
        }
        .await;
        scope.db.unbind();
        crate::outside::close(db, outcome).await
    }

    pub(crate) async fn not_entered(&self, call: Prepared, error: Error, refused: Option<&(dyn Fn() -> CallResult + Send + Sync)>) -> Result<CallResult, Fail> {
        match (refused, error) {
            (Some(refused), Error::Db(error)) if error.is_tenant_access() => Ok(refused()),
            (Some(_), error) => Err(Fail::Error(error)),
            (None, error) => Err(self.refusal_for(call, Fail::Error(error)).await),
        }
    }

    pub(crate) async fn refusal_for(&self, call: Prepared, refused: Fail) -> Fail {
        if matches!(&refused, Fail::Error(error) if error.no_connection()) {
            return refused;
        }
        let mut plain = call;
        plain.sensitive = false;
        plain.cost_estimate = None;
        plain.approval_id = None;
        match self.check(&mut plain, None, None, None).await {
            Err(error) => error,
            Ok(_) => refused,
        }
    }

    pub(crate) async fn refile(&self, call: &mut Prepared, body: ToolError, scope: &Arc<Scope>) -> Result<ToolError, Fail> {
        let Some(db) = scope.db().cloned() else { return Ok(body) };
        match self.check(call, Some(&db), None, None).await {
            Err(Fail::ApprovalRequired(error)) => {
                if let Some(approval) = &error.approval {
                    lock(&scope.filed).insert(approval.id.clone(), call.clone());
                }
                Ok(error)
            }
            Err(Fail::Error(Error::Tool(error))) => Ok(error),
            Err(other) => Err(other),
            Ok(_) => Ok(forbidden(format!("{} needed a person's approval. Call again.", call.tool.name))),
        }
    }

    pub(crate) async fn journaled_in(&self, db: &Db, result: &CallResult) -> Result<bool, Fail> {
        if self.0.journal.is_none() || !result.ok() {
            return Ok(false);
        }
        let row = db.query_opt("SELECT coalesce(current_setting('mados.journaled', true), '') = 'true' AS journaled", &[]).await?;
        Ok(row.and_then(|r| r.bool("journaled")) == Some(true))
    }

    pub(crate) async fn flush_journal(&self, call: &Prepared) {
        if let Some(journal) = &self.0.journal {
            if let Err(error) = journal.flush().await {
                self.report(&error.to_string(), &format!("{} (recovery journal flush)", call.tool.name));
            }
        }
    }

    pub(crate) fn workflow_refused(call: &Prepared, error: &Fail) -> Option<ToolError> {
        if !matches!(call.tenant().principal.kind, PrincipalKind::Workflow | PrincipalKind::WorkflowAiStep) {
            return None;
        }
        let Fail::Error(Error::Db(db_error)) = error else { return None };
        if db_error.is_tenant_access() || db_error.code() != Some(INSUFFICIENT_PRIVILEGE) {
            return None;
        }
        let mut error = forbidden(format!("The database refused {} a right this workflow's step needs. A person must publish the workflow again.", call.tool.name));
        error.setup = Some(true);
        Some(error)
    }

    pub(crate) fn call_options_for_nested(outer: &Prepared, tenant: TenantContext, operation_id: Option<String>, options: &NestedCallOptions) -> CallOptions {
        let mut out = CallOptions::new(tenant, outer.surface);
        out.operation_id = operation_id.map(Value::String);
        out.approval_id = options.approval_id.clone().or_else(|| outer.approval_id.clone());
        out.auto = outer.in_auto_mode;
        out.client_address = outer.client_address.clone();
        out.client_place = outer.client_place.clone();
        out.client_agent = outer.client_agent.clone();
        out.sensitive = options.sensitive.clone();
        out.our_prices = options.our_prices;
        out.as_of = options.as_of;
        out.visitor_field_keys = options.visitor_field_keys.clone().filter(|k| !k.is_empty());
        out
    }

    pub(crate) async fn nested(
        &self,
        outer: &Prepared,
        scope: &Arc<Scope>,
        recorder: Option<&Recorder>,
        via: Vec<String>,
        name: &str,
        input: Value,
        options: NestedCallOptions,
        count: u32,
    ) -> Result<CallResult, Error> {
        let tool = self.0.registry.get(name);
        let place = options.key.as_ref().map_or_else(|| format!("#{count}"), |key| format!("key:{key}"));
        let mut operation_id = None;
        if tool.as_ref().is_some_and(|t| t.changes()) {
            let (Some(outer_operation), Some(_)) = (&outer.operation, recorder) else {
                return Err(Error::other(format!("{} is a read, so it may not call {name}, which changes something.", outer.tool.name)));
            };
            operation_id = Some(format!("nested:{}", &hash_input(&operation_token(&outer.tenant(), &outer_operation.id), &serde_json::json!([name, place]))[..40]));
        }
        let outer_tenant = outer.tenant();
        let platform_step = outer_tenant.principal.kind == PrincipalKind::System && outer.tool.platform_calls.contains(&name);
        let step_done = |result: CallResult| -> Result<CallResult, Error> {
            if let CallResult::Err(error) = &result {
                if platform_step && (error.code == ErrorCode::Internal || error.code == ErrorCode::OperationInProgress && error.stopped_outside.is_none()) {
                    return Err(Error::Tool(error.clone()));
                }
            }
            Ok(result)
        };
        let db = scope.db().cloned();
        let savepoint = format!("nested_{}", scope.next_savepoint());
        if let Some(db) = &db {
            db.batch(&format!("SAVEPOINT {savepoint}")).await?;
        }
        let roll_back = || async {
            if let Some(db) = &db {
                db.batch(&format!("ROLLBACK TO SAVEPOINT {savepoint}; RELEASE SAVEPOINT {savepoint}")).await?;
            }
            Ok::<(), Error>(())
        };
        let mut tenant = outer_tenant.clone();
        let mut entered = false;
        if let Some(sub) = &options.sub_account_id {
            if Some(sub) != outer_tenant.sub_account_id.as_ref() {
                if !self.enter_sub_account(scope, &outer_tenant, sub).await? {
                    roll_back().await?;
                    return Ok(self.failure(Fail::Error(Error::Tool(not_found())), name));
                }
                tenant.sub_account_id = Some(sub.clone());
                entered = true;
            }
        }
        let ahead = Self::grant_under(outer, &outer_tenant, &options).and_then(|under_grant| Ok((under_grant, Self::code_scopes_for(outer, &options)?)));
        let guide = if ahead.is_ok() { self.guide_of(name, &tenant, outer.guide.as_ref()).await } else { None };
        let prepared = (|| -> Result<Prepared, Fail> {
            let (under_grant, code_scopes) = ahead?;
            let as_own = options.as_own_action || lock(&outer.live).signed_in_from.is_some();
            let mut origin = Origin {
                via: via.clone(),
                guide,
                visitor_may_call: outer_tenant.principal.kind == PrincipalKind::Visitor && outer.tool.visitor.as_ref().is_some_and(|v| v.may_call.contains(&name)),
                platform: outer.platform || platform_step,
                held_to_rights_now: outer.held_to_rights_now || options.rights_now,
                under_grant,
                through_code: outer.through_code.clone(),
                code_scopes,
                held_to: held_inside(outer, &options),
                in_created_account: lock(&outer.live).created_from.is_some() || outer.in_created_account,
                ..Origin::default()
            };
            let included = !as_own && (name == crate::LINKED_COPY_CHECK || outer.tool.includes(name));
            if !included && (as_own || outer.tool.calls_as_own(name)) {
                origin.chosen = !matches!(&outer.tool.calls, Some(Calls::Only(names)) if names.contains(&name));
            } else {
                origin.part_of = outer.part_of_inside();
                if included {
                    origin.checked_as = Some(outer.checked_as.clone().unwrap_or_else(|| CheckedAs::of(&outer.tool)));
                    origin.started_with = outer.started_with.clone();
                }
            }
            if !options.own_right {
                if entered && outer.tool.nested_authority == Some(true) {
                    origin.authority = Some(Authority { tenant: outer_tenant.clone(), permission: outer.tool.permission });
                } else if outer.authority.is_some() {
                    origin.authority = outer.authority.clone();
                }
            }
            let call_options = Self::call_options_for_nested(outer, tenant.clone(), operation_id.clone(), &options);
            self.prepare(name, &input, &call_options, origin)
        })();
        let mut call = match prepared {
            Ok(call) => call,
            Err(fail) => {
                roll_back().await?;
                return step_done(self.failure(fail, name));
            }
        };
        let part_of_its_outer = call.checked_as.is_some() && !call.via.is_empty();
        if part_of_its_outer && (outer.sensitive || outer.approved_with_outer) {
            call.approved_with_outer = true;
        }
        if !part_of_its_outer
            && matches!(&outer.tool.calls, Some(Calls::Only(names)) if names.contains(&call.tool.name))
            && call.tool.nested_in.as_ref().is_some_and(|n| n.contains(&outer.tool.name))
            && outer.sensitive
            && outer.approval_id.is_some()
            && approved_by_person(outer_tenant.principal.kind)
        {
            call.covered = true;
        }
        call.confirmed = (part_of_its_outer || call.covered) && outer.approved_by_person();
        if outer.tool.for_code.is_some() && outer.through_code.is_some() {
            call.answers_code = true;
        }
        if matches!(outer.tool.calls, Some(Calls::Any)) && (outer.via.is_empty() || outer.answers_code || outer.hands_back) {
            call.hands_back = true;
        }
        let mut claimed = false;
        if let (true, Some(on)) = (platform_step && !outer.tool.on_events.is_empty() && tool.as_ref().is_some_and(|t| t.changes()), &db) {
            let kind = outer.input.get("recordKind").and_then(Value::as_str);
            let id = outer.input.get("recordId").and_then(Value::as_str);
            if let (Some(kind), Some(id)) = (kind, id) {
                let row = on.query_opt("SELECT public.tool_sent_once_claim($1, $2, $3::uuid, $4) AS claimed", params![outer.tool.name, kind, id, place.as_str()]).await?;
                claimed = row.and_then(|r| r.bool("claimed")) == Some(true);
            }
            if !claimed {
                roll_back().await?;
                let refusal = match (kind, id) {
                    (Some(kind), Some(_)) => forbidden(format!("Sent already: {} sends this once for each {kind}.", outer.tool.name)).sent_already(),
                    _ => forbidden("The event names nothing for this job to send about."),
                };
                return Ok(self.failure(Fail::Error(Error::Tool(refusal)), name));
            }
        }
        let started = lock(&scope.started).clone();
        if let Some(started) = started {
            if started.operation.is_some() && call.tenant().sub_account_id != started.tenant().sub_account_id {
                call.elsewhere = true;
                if options.approval_id.is_none() {
                    call.approval_id = None;
                }
                if scope.whole() {
                    call.covered = true;
                    call.confirmed = outer.approved_by_person();
                }
            }
        }
        let outcome = self.perform(call.clone(), scope, recorder).await;
        boxed(|| async {
            let result = match outcome {
                Ok(result) => {
                    if let (Some(db), true) = (&db, entered) {
                        db.query("SELECT tenancy.leave_sub_account()::boolean AS ok", &[]).await?;
                    }
                    if claimed && !result.ok() {
                        roll_back().await?;
                        let filer = match &result {
                            CallResult::Err(error) if error.code == ErrorCode::ApprovalRequired && !entered => error.approval.as_ref().and_then(|a| lock(&scope.filed).get(&a.id).cloned()).map(|filer| (filer, error.clone())),
                            _ => None,
                        };
                        return step_done(match filer {
                            Some((mut filer, body)) => CallResult::Err(boxed(|| self.refile(&mut filer, body, scope)).await.map_err(Fail::into_error)?),
                            None => result,
                        });
                    }
                    if let Some(db) = &db {
                        db.batch(&format!("RELEASE SAVEPOINT {savepoint}")).await?;
                    }
                    if let CallResult::Err(error) = &result {
                        if !call.elsewhere {
                            if let Some(approval) = &error.approval {
                                lock(&scope.filed).entry(approval.id.clone()).or_insert_with(|| call.clone());
                            }
                        }
                    }
                    result
                }
                Err(fail) if fail.waits_turn() => return Err(madops_base_core::money::refuse(fail.into_error()).await),
                Err(fail) => {
                    if let Some(db) = &db {
                        db.batch(&format!("ROLLBACK TO SAVEPOINT {savepoint}")).await?;
                    }
                    let needs_person = matches!(&fail, Fail::Error(Error::NeedsPerson(_)));
                    let outer_tally = recorder.and_then(|recorder| recorder.spending().tally.clone());
                    let past_outer = crate::spending::past_of_fail(scope, &fail).filter(|past| outer_tally.as_ref().is_some_and(|tally| tally.same(&past.tally)));
                    if let Some(past) = past_outer.as_ref().filter(|past| past.before_handler()) {
                        past.tally.state().past = Some(past.clone());
                        if let Some(db) = &db {
                            db.batch(&format!("RELEASE SAVEPOINT {savepoint}")).await?;
                        }
                        return step_done(CallResult::Err(ToolError::new(ErrorCode::ApprovalRequired, past.needs.message.clone())));
                    }
                    let result = match fail {
                        Fail::Propagated(filer, body) => {
                            let mut filer = *filer;
                            CallResult::Err(boxed(|| self.refile(&mut filer, body, scope)).await.map_err(Fail::into_error)?)
                        }
                        other => match Self::workflow_refused(&call, &other) {
                            Some(refused) => self.failure(Fail::Error(Error::Tool(refused)), name),
                            None => {
                                if needs_person && (past_outer.is_some() || (part_of_its_outer && ((!outer.sensitive && !outer.approved_with_outer) || !outer.approved_by_person()))) {
                                    if let Some(db) = &db {
                                        db.batch(&format!("RELEASE SAVEPOINT {savepoint}")).await?;
                                    }
                                    return Err(other.into_error());
                                }
                                if matches!(&other, Fail::Error(error) if error.may_go_again().is_some()) {
                                    return Err(other.into_error());
                                }
                                self.failure(other, name)
                            }
                        },
                    };
                    if let Some(db) = &db {
                        db.batch(&format!("RELEASE SAVEPOINT {savepoint}")).await?;
                    }
                    result
                }
            };
            step_done(result)
        }).await
    }

    pub(crate) fn grant_under(outer: &Prepared, outer_tenant: &TenantContext, options: &NestedCallOptions) -> Result<Option<String>, Fail> {
        let Some(named) = &options.under_grant else { return Ok(outer.under_grant.clone()) };
        if outer_tenant.principal.kind != PrincipalKind::System {
            return Err(forbidden("Only a platform job's call names an agent's Grant to act under.").into());
        }
        if !is_uuid(named) {
            let shown = utf16_prefix(&madops_base_core::json::stringify(&Value::String(named.clone())), 60);
            return Err(ToolError::invalid(format!("underGrant must be a Grant's id, not {shown}.")).into());
        }
        if let Some(already) = outer.under_grant.as_ref().filter(|already| *already != named) {
            return Err(forbidden(format!("This call acts under Grant {already} already, so its calls cannot act under another.")).into());
        }
        Ok(Some(named.clone()))
    }

    pub(crate) fn code_scopes_for(outer: &Prepared, options: &NestedCallOptions) -> Result<Option<Vec<String>>, Fail> {
        if let Some(scopes) = &outer.code_scopes {
            return Ok(Some(scopes.clone()));
        }
        if outer.through_code.is_none() || outer.tool.for_code.is_none() {
            return Ok(None);
        }
        match &options.code_scopes {
            None => Err(Error::other(format!("{} runs what code asks for, so it gives the code's scopes with each call (codeScopes)", outer.tool.name)).into()),
            Some(scopes) => Ok(Some(scopes.clone())),
        }
    }

    async fn take_quota(&self, tenant: &TenantContext, sql: &'static str, values: Vec<madops_base_core::db::Param>) -> Result<Option<i64>, Error> {
        let Some(database) = &self.0.database else { return Ok(None) };
        let taken = database
            .with_tenant(tenant, &TxOptions::on_request(), |db| async move {
                let row = db.query_opt(sql, &values).await?;
                Ok(row.and_then(|r| r.i64("wait")).unwrap_or(0))
            })
            .await;
        match taken {
            Ok(wait) => Ok(if wait > 0 { Some(wait) } else { None }),
            Err(Error::Db(error)) if error.is_tenant_access() => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub async fn take_visitor_quota(&self, tenant: &TenantContext, key: &str, calls: i64, seconds: i64) -> Result<Option<i64>, Error> {
        if tenant.principal.kind != PrincipalKind::Visitor {
            return Ok(None);
        }
        self.take_quota(tenant, "SELECT public.tool_visitor_quota_take($1, $2, $3) AS wait", params![key, calls, seconds].to_vec()).await
    }

    pub async fn take_key_quota(&self, tenant: &TenantContext, calls: i64, seconds: i64) -> Result<Option<i64>, Error> {
        if tenant.principal.kind != PrincipalKind::App {
            return Ok(None);
        }
        self.take_quota(tenant, "SELECT public.tool_key_quota_take($1, $2) AS wait", params![calls, seconds].to_vec()).await
    }

    pub fn permissions(&self) -> Arc<dyn PermissionCheck> {
        self.0.permissions.clone()
    }

    pub fn estimate(&self, name: &str, input: &Value) -> Result<Option<CostEstimate>, Error> {
        let Some(tool) = self.0.registry.get(name) else { return Ok(None) };
        let Some(spends) = &tool.spends else { return Ok(None) };
        let parsed = parse_input(&tool, input)?;
        Ok(Some((spends.estimate)(&parsed, None)))
    }

    pub async fn quote(&self, name: &str, input: &Value, tenant: &TenantContext, shown: bool) -> Result<Option<CostEstimate>, Error> {
        let Some(tool) = self.0.registry.get(name) else { return Ok(None) };
        let Some(spends) = &tool.spends else { return Ok(None) };
        let parsed = parse_input(&tool, input)?;
        let guide_price = self.guide_of(name, tenant, None).await.map(|guide| guide.price);
        let guide = (spends.estimate)(&parsed, guide_price.as_ref());
        let ask = spends.reserve.as_ref().and_then(|reserve| reserve(&parsed));
        let reservations = self.0.seams.find::<dyn Reservations>();
        let held = match (&ask, &reservations) {
            (Some(ask), Some(reservations)) => {
                let sub = ask.sub_account_id.as_deref().or(tenant.sub_account_id.as_deref());
                match reservations.estimate(tenant, sub, &ask.item, ask.units).await {
                    Some(Ok(price)) => price,
                    _ => None,
                }
            }
            _ => None,
        };
        let ours = match held {
            Some(held) => CostEstimate { amount_micros: held.amount_micros, currency: held.currency, description: guide.description },
            None => guide,
        };
        let Some(sub) = tenant.sub_account_id.as_deref() else { return Ok(Some(ours)) };
        let Some(reservations) = reservations.filter(|_| shown && !spends.named.as_ref().is_some_and(|named| named(&parsed))) else { return Ok(Some(ours)) };
        let asks: Vec<madops_base_core::reservations::HeldItem> = ask.iter().map(|ask| madops_base_core::reservations::HeldItem { item: ask.item.clone(), units: ask.units }).collect();
        Ok(match reservations.shown(tenant, sub, &asks).await {
            None | Some(Ok(None)) => Some(ours),
            Some(Err(_)) => None,
            Some(Ok(Some(client))) => client.into_iter().next().flatten().map(|price| CostEstimate { amount_micros: price.amount_micros, currency: price.currency, description: ours.description }),
        })
    }

    pub async fn log_standing(
        &self,
        tenant: &TenantContext,
        tool: &str,
        entry_id: &str,
        line: madops_base_core::context::ChangeLine,
        events: Vec<madops_base_core::context::BusinessEventInput>,
    ) -> Result<&'static str, Error> {
        let own = self.0.registry.get(tool).filter(|own| own.stands.as_ref().is_some_and(|(kind, _)| *kind == line.record_kind));
        let Some(own) = own else { return Err(Error::other(format!("{tool} keeps no {} that stands (ToolDefinition.stands)", line.record_kind))) };
        let Some(database) = &self.0.database else { return Err(Error::other("logStanding needs the runtime's database")) };
        let this = self.clone();
        let at = tenant.clone();
        let entry_id = entry_id.to_owned();
        database
            .with_tenant(tenant, &TxOptions::on_request(), |db| async move {
                if own.changes() {
                    Claim::Call(own.name.to_owned()).apply(&db).await?;
                }
                this.append_standing(&db, &at, &own, &entry_id, vec![line], events).await
            })
            .await
    }

    pub async fn callable(&self, tenant: &TenantContext, surface: Surface, names: &[String]) -> Result<std::collections::BTreeSet<String>, Error> {
        let Some(database) = &self.0.database else { return Ok(std::collections::BTreeSet::new()) };
        let names = names.to_vec();
        let this = self.clone();
        let at = tenant.clone();
        let found = database
            .with_tenant(tenant, &TxOptions::on_request(), |db| async move {
                db.batch("SAVEPOINT discovery").await?;
                let out = this.callable_on(&db, &at, surface, &names).await;
                db.batch("ROLLBACK TO SAVEPOINT discovery").await?;
                out
            })
            .await;
        match found {
            Ok(names) => Ok(names.into_iter().collect()),
            Err(Error::Db(error)) if error.is_tenant_access() => Ok(std::collections::BTreeSet::new()),
            Err(error) => Err(error),
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Origin {
    pub via: Vec<String>,
    pub detached: bool,
    pub visitor_may_call: bool,
    pub platform: bool,
    pub checked_as: Option<CheckedAs>,
    pub part_of: Vec<String>,
    pub chosen: bool,
    pub authority: Option<Authority>,
    pub event_id: Option<String>,
    pub held_to_rights_now: bool,
    pub under_grant: Option<String>,
    pub through_code: Option<String>,
    pub code_scopes: Option<Vec<String>>,
    pub held_to: Option<HeldTo>,
    pub in_created_account: bool,
    pub started_with: Option<String>,
    pub guide: Option<AccountGuide>,
}

