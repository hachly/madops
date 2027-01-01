// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, Place as LinePlace};
use madops_base::db::{ConnectionId, Db, Param, Row};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::kit::approvals::withdraw_request;
use madops_base::params;
use madops_base::record::Place;
use madops_base::record::fields::{LoadFields, hidden_keys, load_fields};
use madops_base::record::hooks::{KindHooks, RecordMerge, TrashMove, UndoLine, count_moves};
use madops_base::record::kinds::standard_values;
use madops_base::record::asked::unseen_ids;
use madops_base::record::merge_fields::{contact_merge_field, merge_key};
use madops_base::record::state::{Put, RecordUndoTarget, Restored, Taken, UndoItem, find_records, owner_partners_of, take_again, take_records};
use madops_base::json::JsonObject;
use madops_base::seams::engine::{EnrollmentFilter, EnrollmentState, EnrollmentStatus, end_enrollments as end_in_engine, move_enrollment_records, move_enrollments_by_hand, read_enrollments};
use madops_base::shared::email::normalise_email;
use madops_base::shared::hidden_addresses::{HiddenAddresses, hidden_addresses, hides_any, without_addresses, without_copy_addresses, words_as_seen};
use madops_base::z::js_trim;
use regex::Regex;
use serde_json::{Value, json};

use crate::agent_tool::{PARTLY, ROUNDS};
use crate::definition::{TEMPLATE_FIELDS, merge_fields, steps_of};
use crate::js::Obj;
use crate::renew::NEW_VERSION;
use crate::sight::{Judge, Need, facts_as_seen, is_withheld, one_or_many, withhold_answers};
use crate::store::{db_of, kind_name, opt_str, parse_definition_value, version_of};
use crate::tools::appointments::EACH_DATE;
use crate::tools::failures::{FAULT, NOT_DELIVERED, OUTCOME_UNREAD};
use crate::trash::{enrollments_following_records, follow_trash, plan_trash_follow_for_undo, trashed_reason};

pub const ENROLLMENT_KIND: &str = "workflow-enrollment";
pub const ALREADY_ACTIVE: &str = "already active";

#[derive(Clone, Debug, PartialEq)]
pub struct EnrollmentRow {
    pub sub_account_id: String,
    pub account_id: String,
    pub id: String,
    pub workflow_id: String,
    pub workflow_name: Option<String>,
    pub version: i64,
    pub record_kind: Option<String>,
    pub record_id: Option<String>,
    pub about: Option<String>,
    pub status: String,
    pub current_step_id: Option<String>,
    pub waiting_on: Value,
    pub started_by: Value,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub end_reason: Option<String>,
    pub ended_by: Value,
    pub test: bool,
    pub log: Vec<Value>,
    pub row_version: i64,
    pub next_run_at: Option<Option<String>>,
}

impl EnrollmentRow {
    pub fn from_row(row: &Row) -> Self {
        EnrollmentRow {
            sub_account_id: row.string("sub_account_id"),
            account_id: row.string("account_id"),
            id: row.string("id"),
            workflow_id: row.string("workflow_id"),
            workflow_name: if row.has("workflow_name") { opt_str(row, "workflow_name") } else { None },
            version: row.i64("version").unwrap_or(0),
            record_kind: opt_str(row, "record_kind"),
            record_id: opt_str(row, "record_id"),
            about: opt_str(row, "about"),
            status: row.string("status"),
            current_step_id: opt_str(row, "current_step_id"),
            waiting_on: row.value("waiting_on"),
            started_by: row.value("started_by"),
            started_at: row.string("started_at"),
            ended_at: opt_str(row, "ended_at"),
            end_reason: opt_str(row, "end_reason"),
            ended_by: row.value("ended_by"),
            test: row.bool("test").unwrap_or(false),
            log: row.value("log").as_array().cloned().unwrap_or_default(),
            row_version: row.i64("row_version").unwrap_or(0),
            next_run_at: if row.has("next_run_at") { Some(opt_str(row, "next_run_at")) } else { None },
        }
    }
}

pub fn next_run_of(row: &EnrollmentRow) -> Option<String> {
    if row.status != "active" {
        return None;
    }
    let until = row.waiting_on.get("until").and_then(Value::as_str).map(str::to_owned);
    until.max(row.next_run_at.clone().flatten())
}

pub const ENROLLMENT_COLUMNS: &str = "e.sub_account_id, e.account_id, e.id, e.workflow_id, w.name AS workflow_name, e.version, e.record_kind, e.record_id, e.about, e.status, e.current_step_id, e.waiting_on, e.started_by, e.started_at, e.ended_at, e.end_reason, e.ended_by, e.test, e.log, e.row_version";

pub const ENROLLMENT_FROM: &str = "workflow_enrollments e JOIN workflows w ON w.account_id = e.account_id AND w.id = e.workflow_id";

pub fn to_enrollment(row: &EnrollmentRow) -> Value {
    let record = match (&row.record_kind, &row.record_id) {
        (Some(kind), Some(id)) => json!({ "kind": kind, "id": id }),
        _ => Value::Null,
    };
    json!({
        "id": row.id,
        "workflowId": row.workflow_id,
        "workflowName": row.workflow_name.clone().unwrap_or_default(),
        "version": row.version,
        "record": record,
        "status": row.status,
        "currentStepId": row.current_step_id,
        "waitingOn": row.waiting_on,
        "startedBy": row.started_by,
        "startedAt": row.started_at,
        "endedAt": row.ended_at,
        "endReason": row.end_reason,
        "endedBy": row.ended_by,
        "failed": failed_step(&row.log),
        "test": row.test,
    })
}

fn failed_step(log: &[Value]) -> bool {
    let mut last: HashMap<&str, bool> = HashMap::new();
    for entry in log {
        if let Some(step_id) = step_id_of(entry) {
            last.insert(step_id, entry["outcome"] == "failed");
        }
    }
    last.into_values().any(|failed| failed)
}

static RUNNING_STEPS: Mutex<Vec<(ConnectionId, String)>> = Mutex::new(Vec::new());

fn running_steps() -> std::sync::MutexGuard<'static, Vec<(ConnectionId, String)>> {
    RUNNING_STEPS.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn running_on(db: &Db) -> Option<String> {
    let connection = db.connection_id();
    running_steps().iter().rev().find(|(on, _)| *on == connection).map(|(_, id)| id.clone())
}

pub struct StepRuns {
    connection: ConnectionId,
}

impl StepRuns {
    pub fn is_on(&self, db: &Db) -> bool {
        self.connection == db.connection_id()
    }
}

impl Drop for StepRuns {
    fn drop(&mut self) {
        let mut steps = running_steps();
        if let Some(index) = steps.iter().rposition(|(on, _)| *on == self.connection) {
            steps.remove(index);
        }
    }
}

pub fn step_runs_on(db: &Db, enrollment_id: &str) -> StepRuns {
    let connection = db.connection_id();
    running_steps().push((connection.clone(), enrollment_id.to_owned()));
    StepRuns { connection }
}

pub fn step_runs_here(db: &Db, enrollment_id: &str) -> bool {
    running_on(db).as_deref() == Some(enrollment_id)
}

async fn end_in_engine_here(db: &Db, ids: &[String], detail: &Obj) -> Result<(), Error> {
    let running = running_on(db);
    let ids: Vec<String> = ids.iter().filter(|id| Some(id.as_str()) != running.as_deref()).cloned().collect();
    end_in_engine(db, &ids, detail).await?;
    Ok(())
}

pub fn with_sight(entry: &Value, sight: Option<&Obj>) -> Value {
    match sight {
        Some(sight) if !sight.is_empty() => {
            let mut out = entry.as_object().cloned().unwrap_or_default();
            out.insert("sight".into(), Value::Object(sight.clone()));
            Value::Object(out)
        }
        _ => entry.clone(),
    }
}

fn strings_of(value: Option<&Value>) -> Option<Vec<String>> {
    value.and_then(Value::as_array).map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

fn needs_kept(entry: &Value, facts: &Obj) -> Vec<(String, Need)> {
    let mut out: Vec<(String, Need)> = Vec::new();
    if let Some(Value::Object(sight)) = entry.get("sight") {
        for (fact, need) in sight {
            let Value::Object(need) = need else { continue };
            let record = match need.get("record") {
                Some(Value::Object(record)) => match record.get("kind") {
                    Some(Value::String(kind)) => Some((kind.clone(), one_or_many(record.get("id")))),
                    _ => None,
                },
                _ => None,
            };
            out.push((
                fact.clone(),
                Need { fields: strings_of(need.get("fields")), record, module: need.get("module").and_then(Value::as_str).map(str::to_owned), keyed: need.get("keyed") == Some(&Value::Bool(true)) },
            ));
        }
        return out;
    }
    if let Some(Value::Object(holds)) = entry.get("holds") {
        for (fact, fields) in holds {
            if let Some(named) = strings_of(Some(fields)) {
                out.push((fact.clone(), Need { fields: Some(named), ..Need::default() }));
            }
        }
        return out;
    }
    if let Some(Value::String(field)) = facts.get("field") {
        for fact in ["from", "to", "date"] {
            out.push((fact.to_owned(), Need { fields: Some(vec![field.clone()]), ..Need::default() }));
        }
    }
    out.push(("name".to_owned(), Need { fields: Some(vec!["firstName".to_owned(), "lastName".to_owned()]), ..Need::default() }));
    out
}

async fn started_as_seen(entry: &Value, kind: Option<&str>, judge: &Judge<'_>) -> Result<(Value, Vec<String>), Error> {
    let mut plain = entry.as_object().cloned().unwrap_or_default();
    plain.remove("holds");
    plain.remove("sight");
    plain.remove("back");
    plain.remove(EACH_DATE);
    plain.insert("output".into(), Value::Null);
    let Some(Value::Object(input)) = plain.get("input").cloned() else { return Ok((Value::Object(plain), Vec::new())) };
    let mut needs = needs_kept(entry, &input);
    if entry.get("sight").is_none() && ["formId", "surveyId", "quizId"].iter().any(|form| input.contains_key(*form)) {
        needs.push(("answers".to_owned(), Need { keyed: true, ..Need::default() }));
    }
    let mut shown = facts_as_seen(&input, &needs, kind, Some(judge)).await?;
    withhold_answers(&mut shown, &needs, judge).await?;
    let hidden: BTreeSet<String> = match kind {
        None => BTreeSet::new(),
        Some(kind) => judge.hidden(kind).await?,
    };
    let named: Vec<String> = shown.facts.keys().filter(|fact| hidden.contains(*fact)).cloned().collect();
    if shown.withheld.is_empty() && named.is_empty() {
        return Ok((Value::Object(plain), Vec::new()));
    }
    let facts: Obj = shown.facts.into_iter().filter(|(fact, _)| !named.contains(fact)).collect();
    plain.insert("input".into(), Value::Object(facts));
    let mut withheld = shown.withheld;
    withheld.extend(named);
    Ok((Value::Object(plain), withheld))
}

fn place_of_row(row: &EnrollmentRow) -> Place {
    Place::new(row.sub_account_id.clone(), row.account_id.clone())
}

async fn hidden_for(ctx: &Ctx, db: &Db, place: &Place, kind: Option<&str>) -> Result<BTreeSet<String>, Error> {
    match kind {
        Some(kind) if !ctx.visibility.hidden_fields.is_empty() => Ok(hidden_keys(&load_fields(db, place, Some(kind), LoadFields::default()).await?, &ctx.visibility)),
        _ => Ok(BTreeSet::new()),
    }
}

fn known_of(kind: Option<&str>, hidden: &BTreeSet<String>) -> BTreeMap<String, BTreeSet<String>> {
    match kind {
        None => BTreeMap::new(),
        Some(kind) => BTreeMap::from([(kind.to_owned(), hidden.clone())]),
    }
}

pub async fn log_as_seen(ctx: &Ctx, row: &EnrollmentRow) -> Result<Vec<Value>, Error> {
    let place = place_of_row(row);
    let db = db_of(ctx)?;
    let kind = row.record_kind.as_deref();
    let hidden = hidden_for(ctx, db, &place, kind).await?;
    let judge = Judge::new(ctx, place.clone(), known_of(kind, &hidden));
    let steps = VersionSteps::new(db, &row.account_id, Some(&row.workflow_id), Some(row.version), &row.log);
    let seen = log_seen_with(&row.log, &hidden, kind, &judge, &steps).await?;
    let records = records_as_seen(ctx, &place, row.record_id.as_deref(), seen, &steps).await?;
    Ok(with_versions(addresses_as_seen(&records, &hidden_addresses(&ctx.visibility.hidden_fields))))
}

const PHONE_CHANNELS: [&str; 4] = ["sms", "mms", "whatsapp", "call"];

fn texts_of(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(text)) => vec![text.clone()],
        Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

fn texts_masked(value: &Value, mask: &dyn Fn(&str) -> String) -> Value {
    match value {
        Value::String(text) => Value::String(mask(text)),
        Value::Array(list) => Value::Array(list.iter().map(|item| texts_masked(item, mask)).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), texts_masked(v, mask))).collect()),
        other => other.clone(),
    }
}

pub fn said_as_seen(said: &Value, hidden: &HiddenAddresses) -> Value {
    texts_masked(said, &|text| words_as_seen(text, hidden))
}

pub fn reasons_as_seen(mut enrollment: Value, hidden: &HiddenAddresses) -> Value {
    for at in ["/waitingOn/reason", "/endReason"] {
        if let Some(said) = enrollment.pointer_mut(at) {
            *said = said_as_seen(said, hidden);
        }
    }
    enrollment
}

pub fn addresses_as_seen(log: &[Value], hidden: &HiddenAddresses) -> Vec<Value> {
    if !hides_any(hidden) {
        return log.to_vec();
    }
    log.iter()
        .map(|entry| {
            if entry.get("stepId").is_none_or(Value::is_null) {
                return entry.clone();
            }
            let empty = Obj::new();
            let input = entry.get("input").and_then(Value::as_object).unwrap_or(&empty);
            let output = entry.get("output").and_then(Value::as_object).unwrap_or(&empty);
            let channel = output.get("channel").and_then(Value::as_str).or_else(|| input.get("channel").and_then(Value::as_str));
            let email = channel == Some("email");
            if !((email && hidden.email) || (channel.is_some_and(|c| PHONE_CHANNELS.contains(&c)) && hidden.phone)) || output.get("direction") == Some(&json!("internal")) {
                return entry.clone();
            }
            let not_sent: Vec<String> = match output.get("notSentTo") {
                Some(Value::Array(list)) => list.iter().filter_map(|copy| copy.get("address").and_then(Value::as_str)).map(str::to_owned).collect(),
                _ => Vec::new(),
            };
            let kept = |list: Vec<String>| -> Vec<String> {
                list.into_iter()
                    .filter(|a| !a.is_empty())
                    .flat_map(|a| if email { let n = normalise_email(&a).unwrap_or_else(|| a.clone()); vec![a, n] } else { vec![a] })
                    .collect()
            };
            let copies = if email {
                let mut all = texts_of(input.get("cc"));
                all.extend(texts_of(input.get("bcc")));
                all.extend(texts_of(output.get("cc")));
                all.extend(texts_of(output.get("bcc")));
                all.extend(not_sent);
                kept(all)
            } else {
                Vec::new()
            };
            let mut all = texts_of(input.get("to"));
            all.extend(texts_of(output.get("to")));
            all.extend(texts_of(output.get("replyTo")));
            all.extend(copies.clone());
            let theirs = kept(all);
            if theirs.is_empty() {
                return entry.clone();
            }
            let copy_refs: Vec<Option<&str>> = copies.iter().map(|c| Some(c.as_str())).collect();
            let their_refs: Vec<Option<&str>> = theirs.iter().map(|c| Some(c.as_str())).collect();
            let mask = |text: &str| without_addresses(&without_copy_addresses(text, &copy_refs), &their_refs);
            let mut out = entry.as_object().cloned().unwrap_or_default();
            out.insert("input".into(), texts_masked(entry.get("input").unwrap_or(&Value::Null), &mask));
            out.insert("output".into(), texts_masked(entry.get("output").unwrap_or(&Value::Null), &mask));
            let reason = match entry.get("reason") {
                Some(Value::String(reason)) => Value::String(mask(reason)),
                _ => Value::Null,
            };
            out.insert("reason".into(), reason);
            Value::Object(out)
        })
        .map(|mut entry| {
            for part in ["input", "output", "reason", "printed"] {
                if let Some(said) = entry.get_mut(part) {
                    *said = said_as_seen(said, hidden);
                }
            }
            entry
        })
        .collect()
}

static UUID_TEXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("uuid pattern"));

fn ids_in(value: &Value, out: &mut Vec<String>, depth: usize) {
    if out.len() >= 500 || depth > 10 {
        return;
    }
    match value {
        Value::String(text) => {
            if UUID_TEXT.is_match(text) {
                let lower = text.to_lowercase();
                if !out.contains(&lower) {
                    out.push(lower);
                }
            }
        }
        Value::Array(list) => {
            for item in list {
                ids_in(item, out, depth + 1);
            }
        }
        Value::Object(map) => {
            for item in map.values() {
                ids_in(item, out, depth + 1);
            }
        }
        _ => {}
    }
}

fn read_of(name: &str) -> String {
    js_trim(name.split('|').next().unwrap_or("")).to_owned()
}

fn reads_steps(step: &Value, from: &HashSet<String>) -> bool {
    merge_fields(step).iter().any(|name| {
        let read = read_of(name);
        from.iter().any(|id| read == format!("steps.{id}") || read.starts_with(&format!("steps.{id}.")))
    })
}

pub const UNSEEN_RECORD_REASON: &str = "Acts on a Record your Role can't see.";

pub fn step_id_of(entry: &Value) -> Option<&str> {
    entry.get("stepId").and_then(Value::as_str)
}

async fn records_as_seen(ctx: &Ctx, place: &Place, enrolled: Option<&str>, log: Vec<Value>, steps: &VersionSteps<'_>) -> Result<Vec<Value>, Error> {
    let named: Vec<Vec<String>> = log
        .iter()
        .map(|entry| {
            let mut out = Vec::new();
            if step_id_of(entry).is_some() {
                let list = json!([entry.get("input").cloned().unwrap_or(Value::Null), entry.get("output").cloned().unwrap_or(Value::Null), entry.get("printed").cloned().unwrap_or(Value::Null)]);
                ids_in(&list, &mut out, 0);
            }
            out
        })
        .collect();
    let mut ids: Vec<String> = Vec::new();
    for set in &named {
        for id in set {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
    }
    if let Some(enrolled) = enrolled {
        let lower = enrolled.to_lowercase();
        ids.retain(|id| *id != lower);
    }
    if ids.is_empty() {
        return Ok(log);
    }
    let unseen: HashSet<String> = unseen_ids(ctx, place, &ids).await?.iter().map(|id| id.to_lowercase()).collect();
    if unseen.is_empty() {
        return Ok(log);
    }
    let mut hidden_at: BTreeSet<usize> = named.iter().enumerate().filter(|(_, set)| set.iter().any(|id| unseen.contains(id))).map(|(i, _)| i).collect();
    let first = hidden_at.iter().copied().min().unwrap_or(log.len()).min(log.len());
    let definition = steps.get().await;
    let reads = |step_id: &str, from: &HashSet<String>| -> bool {
        match &definition {
            None => true,
            Some(list) => list.iter().any(|step| step.get("id").and_then(Value::as_str) == Some(step_id) && reads_steps(step, from)),
        }
    };
    let mut grew = true;
    while grew {
        grew = false;
        let from: HashSet<String> = hidden_at.iter().filter_map(|i| log.get(*i).and_then(step_id_of)).filter(|id| !id.is_empty()).map(str::to_owned).collect();
        for (i, entry) in log.iter().enumerate() {
            let Some(step_id) = step_id_of(entry) else { continue };
            if hidden_at.contains(&i) || i < first || !reads(step_id, &from) {
                continue;
            }
            hidden_at.insert(i);
            grew = true;
        }
    }
    Ok(log
        .into_iter()
        .enumerate()
        .map(|(i, entry)| {
            if !hidden_at.contains(&i) {
                return entry;
            }
            let mut shown = entry.as_object().cloned().unwrap_or_default();
            shown.insert("input".into(), Value::Null);
            shown.insert("output".into(), Value::Null);
            let reason = if entry.get("reason").is_none_or(Value::is_null) { Value::Null } else { json!(UNSEEN_RECORD_REASON) };
            shown.insert("reason".into(), reason);
            shown.remove("printed");
            Value::Object(shown)
        })
        .collect())
}

pub struct VersionSteps<'a> {
    db: &'a Db,
    account_id: String,
    workflow_id: Option<String>,
    versions: Vec<i64>,
    templates: Vec<Value>,
    read: Mutex<Option<Option<Vec<Value>>>>,
}

impl<'a> VersionSteps<'a> {
    pub fn new(db: &'a Db, account_id: &str, workflow_id: Option<&str>, version: Option<i64>, log: &[Value]) -> Self {
        let versions = version.into_iter().chain(log.iter().filter_map(version_before)).collect();
        let templates = log.iter().filter_map(|entry| Some(json!({ "id": step_id_of(entry)?, TEMPLATE_FIELDS: entry["input"].get(TEMPLATE_FIELDS)? }))).collect();
        VersionSteps { templates, db, account_id: account_id.to_owned(), workflow_id: workflow_id.map(str::to_owned), versions, read: Mutex::new(None) }
    }

    pub async fn get(&self) -> Option<Vec<Value>> {
        if let Some(read) = self.read.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone() {
            return read;
        }
        let read = self.read_all().await;
        *self.read.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(read.clone());
        read
    }

    async fn read_all(&self) -> Option<Vec<Value>> {
        let workflow_id = self.workflow_id.as_ref().filter(|_| !self.versions.is_empty())?;
        let mut steps = self.templates.clone();
        for version in &self.versions {
            let found = version_of(self.db, &self.account_id, workflow_id, *version).await.ok()??;
            steps.extend(steps_of(&parse_definition_value(&found.definition).ok()?));
        }
        Some(steps)
    }
}

fn version_before(entry: &Value) -> Option<i64> {
    entry.get("version").and_then(Value::as_i64).filter(|_| entry.get("outcome").and_then(Value::as_str) == Some(NEW_VERSION))
}

pub fn with_versions(mut log: Vec<Value>) -> Vec<Value> {
    let mut ran = None;
    for entry in log.iter_mut().rev() {
        ran = version_before(entry).or(ran);
        if let Some(ran) = ran {
            entry["version"] = json!(ran);
        }
    }
    log
}

pub async fn enrollment_logged_as(ctx: &Ctx, place: &Place, snapshot: Value, hidden: &BTreeSet<String>) -> Result<Value, Error> {
    let Value::Object(state) = &snapshot else { return Ok(snapshot) };
    let Some(Value::Array(log)) = state.get("log") else { return Ok(snapshot) };
    let workflow_id = state.get("workflowId").and_then(Value::as_str).map(str::to_owned);
    let version = state.get("version").and_then(Value::as_f64).map(|v| v as i64);
    let record = state.get("record");
    let enrolled = record.and_then(|r| r.as_object()).and_then(|r| r.get("id")).and_then(Value::as_str).map(str::to_owned);
    let kind = record.and_then(|r| r.as_object()).and_then(|r| r.get("kind")).and_then(Value::as_str).map(str::to_owned);
    let judge = Judge::new(ctx, place.clone(), known_of(kind.as_deref(), hidden));
    let db = db_of(ctx)?;
    let steps = VersionSteps::new(db, &ctx.tenant.account_id, workflow_id.as_deref(), version, log);
    let seen = log_seen_with(log, hidden, kind.as_deref(), &judge, &steps).await?;
    let records = records_as_seen(ctx, place, enrolled.as_deref(), seen, &steps).await?;
    let mut out = state.clone();
    let hidden = hidden_addresses(&ctx.visibility.hidden_fields);
    out.insert("log".into(), Value::Array(addresses_as_seen(&records, &hidden)));
    Ok(reasons_as_seen(Value::Object(out), &hidden))
}

async fn log_seen_with(log: &[Value], hidden: &BTreeSet<String>, kind: Option<&str>, judge: &Judge<'_>, steps: &VersionSteps<'_>) -> Result<Vec<Value>, Error> {
    let rule = seen_rule(log, hidden, kind, None, judge, steps).await?;
    Ok(rule
        .started
        .iter()
        .map(|entry| {
            if !rule.hides(step_id_of(entry)) {
                return entry.clone();
            }
            let mut out = entry.as_object().cloned().unwrap_or_default();
            out.insert("input".into(), Value::Null);
            out.insert("output".into(), Value::Null);
            let reason = if entry.get("reason").is_none_or(Value::is_null) { Value::Null } else { json!(HIDDEN_REASON) };
            out.insert("reason".into(), reason);
            Value::Object(out)
        })
        .collect())
}

pub const ABOUT_CONTACT: &str = "contactId";

pub const WAITED: &str = "waited";
pub const IN_UNPROVEN_CHAT: &str = "unproven";

pub struct SeenRule {
    started: Vec<Value>,
    open: bool,
    hidden_as: HashSet<String>,
    contact_hidden_as: HashSet<String>,
    contact_unseen: bool,
    withheld: Vec<String>,
    steps: Option<Vec<Value>>,
    unseen: HashSet<String>,
}

static RECORD_PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(record|contact)\.(fields\.)?").expect("record prefix"));
static FIELD_SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[.|]").expect("field split"));

impl SeenRule {
    fn names_hidden(&self, name: &str) -> bool {
        let read = read_of(name);
        if read == "trigger" || read.starts_with("trigger.") {
            let fact = if read == "trigger" { "" } else { &read["trigger.".len()..] };
            return !self.withheld.is_empty() && (fact.is_empty() || is_withheld(&self.withheld, fact) || self.withheld.iter().any(|w| w.starts_with(&format!("{fact}."))));
        }
        let hidden_as = match read.split('.').next() {
            Some("record") => &self.hidden_as,
            Some("contact") if self.contact_unseen => return true,
            Some("contact") => &self.contact_hidden_as,
            _ => return false,
        };
        let standard = contact_merge_field(&read);
        let mut reads: Vec<String> = if standard.is_some_and(|s| s.name == "contact.name") {
            vec!["firstName".to_owned(), "lastName".to_owned()]
        } else {
            vec![standard.map(|s| s.key.to_owned()).unwrap_or_default()]
        };
        let rest = RECORD_PREFIX.replace(&read, "").into_owned();
        reads.push(FIELD_SPLIT.split(&rest).next().unwrap_or("").to_owned());
        reads.iter().any(|key| !key.is_empty() && hidden_as.contains(&merge_key(key)))
    }

    pub fn hides(&self, step_id: Option<&str>) -> bool {
        if !self.open {
            return false;
        }
        match step_id {
            None => false,
            Some(id) => self.steps.is_none() || self.unseen.contains(id),
        }
    }

    pub fn reads_hidden(&self, name: &str) -> bool {
        if !self.open {
            return false;
        }
        if self.names_hidden(name) {
            return true;
        }
        let read = read_of(name);
        if !read.starts_with("steps.") {
            return false;
        }
        self.hides(Some(read.split('.').nth(1).unwrap_or("")))
    }
}

async fn seen_rule(log: &[Value], hidden: &BTreeSet<String>, kind: Option<&str>, contact_id: Option<&str>, judge: &Judge<'_>, steps_of_version: &VersionSteps<'_>) -> Result<SeenRule, Error> {
    let mut started: Vec<Value> = Vec::new();
    let mut withheld: Vec<String> = Vec::new();
    let mut about: Vec<String> = contact_id.filter(|_| kind != Some("contact")).map(str::to_owned).into_iter().collect();
    for entry in log {
        if step_id_of(entry).is_some() {
            let mut shown = entry.as_object().cloned().unwrap_or_default();
            shown.remove("visitorData");
            shown.remove(WAITED);
            shown.remove(IN_UNPROVEN_CHAT);
            let refused = shown.remove(FAULT).is_some();
            if refused
                && let Some(rest) = entry.get("reason").and_then(Value::as_str).and_then(|reason| reason.strip_prefix(OUTCOME_UNREAD))
                && judge.may("conversations").await?
            {
                shown.insert("reason".into(), json!(format!("{NOT_DELIVERED}{rest}")));
            }
            shown.remove(PARTLY);
            shown.remove(ROUNDS);
            if let Some(Value::String(id)) = shown.remove(ABOUT_CONTACT) {
                about.push(id);
            }
            started.push(Value::Object(shown));
            continue;
        }
        let (seen, held) = started_as_seen(entry, kind, judge).await?;
        started.push(seen);
        withheld.extend(held);
    }
    let of_contact = match (kind, about.is_empty()) {
        (Some("contact"), _) => hidden.clone(),
        (_, true) => BTreeSet::new(),
        (_, false) => judge.hidden("contact").await?,
    };
    let mut contact_unseen = false;
    for id in &about {
        contact_unseen = contact_unseen || !judge.sees("contact", id).await?;
    }
    let keys = |hidden: &BTreeSet<String>| -> HashSet<String> { hidden.iter().map(|h| merge_key(h)).collect() };
    let open = !(hidden.is_empty() && withheld.is_empty() && of_contact.is_empty() && !contact_unseen);
    let mut rule = SeenRule { started, open, hidden_as: keys(hidden), contact_hidden_as: keys(&of_contact), contact_unseen, withheld, steps: None, unseen: HashSet::new() };
    if !open {
        return Ok(rule);
    }
    let steps = steps_of_version.get().await;
    let named = |step: &Value| -> bool {
        let copies: Vec<String> = if step.get("kind").and_then(Value::as_str) == Some("update") {
            step.get("changes")
                .and_then(Value::as_array)
                .map(|changes| {
                    changes
                        .iter()
                        .filter(|c| c.get("op").and_then(Value::as_str) == Some("copy"))
                        .filter_map(|c| c.get("from").and_then(Value::as_str))
                        .map(|from| from.strip_prefix("fields.").unwrap_or(from).to_owned())
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        merge_fields(step).iter().any(|name| rule.names_hidden(name)) || copies.iter().any(|key| !key.is_empty() && rule.hidden_as.contains(&merge_key(key)))
    };
    let mut unseen: HashSet<String> = steps.iter().flatten().filter(|s| named(s)).filter_map(|s| s.get("id").and_then(Value::as_str)).map(str::to_owned).collect();
    let mut grew = !unseen.is_empty();
    while grew {
        grew = false;
        for step in steps.iter().flatten() {
            let id = step.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            if unseen.contains(&id) || !reads_steps(step, &unseen) {
                continue;
            }
            unseen.insert(id);
            grew = true;
        }
    }
    rule.steps = steps;
    rule.unseen = unseen;
    Ok(rule)
}

pub type ReadsHidden = Arc<dyn Fn(&str) -> bool + Send + Sync>;

pub async fn merge_fields_hidden_from(reader: &Ctx, row: &EnrollmentRow, contact_id: Option<&str>) -> Result<ReadsHidden, Error> {
    let place = place_of_row(row);
    let kind = row.record_kind.as_deref();
    let db = db_of(reader)?;
    let hidden = hidden_for(reader, db, &place, kind).await?;
    let judge = Judge::new(reader, place.clone(), known_of(kind, &hidden));
    let steps = VersionSteps::new(db, &row.account_id, Some(&row.workflow_id), Some(row.version), &row.log);
    let rule = seen_rule(&row.log, &hidden, kind, contact_id, &judge, &steps).await?;
    Ok(Arc::new(move |name: &str| rule.reads_hidden(name)))
}

pub const HIDDEN_REASON: &str = "Uses a field your Role can't see.";

pub const KEPT_IN_TRASH: &str = "keptInTrash";

pub fn holds_kept_answer(output: Option<&Value>) -> bool {
    matches!(output, Some(Value::Object(map)) if map.contains_key(KEPT_IN_TRASH))
}

pub fn without_kept_answer(entry: &Value) -> Value {
    if holds_kept_answer(entry.get("output")) {
        let mut out = entry.as_object().cloned().unwrap_or_default();
        out.insert("output".into(), Value::Null);
        Value::Object(out)
    } else {
        entry.clone()
    }
}

fn state_of(row: &EnrollmentRow) -> JsonObject {
    let mut out = to_enrollment(row).as_object().cloned().unwrap_or_default();
    out.insert("log".into(), Value::Array(row.log.iter().map(without_kept_answer).collect()));
    out
}

pub fn log_enrollment(ctx: &Ctx, before: Option<&EnrollmentRow>, after: &EnrollmentRow) {
    let mut line = ChangeLine::new(ENROLLMENT_KIND, after.id.clone(), before.map(state_of), Some(state_of(after)), before.map(|b| b.row_version), after.row_version);
    line.sub_account = LinePlace::of(Some(after.sub_account_id.clone()));
    ctx.activity.change(line);
    enrollment_events(ctx, before, after);
}

pub const ENROLLMENT_STARTED: &str = "workflows.enrollment.started";
pub const STEP_ERRORED: &str = "workflows.step.errored";

pub fn enrollment_events(ctx: &Ctx, before: Option<&EnrollmentRow>, after: &EnrollmentRow) {
    if after.test {
        return;
    }
    if before.is_none() {
        let mut data = Obj::new();
        data.insert("enrollmentId".into(), json!(after.id));
        data.insert("workflowId".into(), json!(after.workflow_id));
        data.insert("startedBy".into(), after.started_by.get("kind").cloned().unwrap_or(Value::Null));
        if let Some(trigger_id) = after.started_by.get("triggerId") {
            data.insert("triggerId".into(), trigger_id.clone());
        }
        data.insert("contactId".into(), if after.record_kind.as_deref() == Some("contact") { json!(after.record_id) } else { Value::Null });
        data.insert("at".into(), json!(after.started_at));
        let mut event = BusinessEventInput::new(ENROLLMENT_STARTED, data);
        event.sub_account = LinePlace::SubAccount(after.sub_account_id.clone());
        ctx.activity.event(event);
    }
    step_errors(ctx, after, before.map_or(&[], |b| &b.log), &after.log);
}

pub fn step_errors(ctx: &Ctx, row: &EnrollmentRow, before: &[Value], log: &[Value]) {
    if row.test {
        return;
    }
    for (n, entry) in log.iter().enumerate() {
        let Some(step_id) = step_id_of(entry) else { continue };
        let outcome = entry.get("outcome").and_then(Value::as_str).unwrap_or("");
        if (outcome != "failed" && outcome != "stopped") || before.get(n) == Some(entry) {
            continue;
        }
        let at = entry.get("at").cloned().unwrap_or(Value::Null);
        let data = json!({ "errorId": format!("{}:{n}:{}", row.id, at.as_str().unwrap_or("")), "enrollmentId": row.id, "workflowId": row.workflow_id, "stepId": step_id, "outcome": outcome, "at": at });
        let mut event = BusinessEventInput::new(STEP_ERRORED, data.as_object().cloned().unwrap_or_default());
        event.sub_account = LinePlace::SubAccount(row.sub_account_id.clone());
        ctx.activity.event(event);
    }
}

pub fn log_entry(now: i64, step_id: Option<&str>, outcome: &str, reason: Option<&str>, extra: Obj) -> Value {
    let mut out = Obj::new();
    out.insert("stepId".into(), json!(step_id));
    out.insert("at".into(), json!(iso_ms(now)));
    out.insert("outcome".into(), json!(outcome));
    out.insert("branch".into(), Value::Null);
    out.insert("reason".into(), json!(reason));
    out.insert("input".into(), Value::Null);
    out.insert("output".into(), Value::Null);
    out.insert("messageId".into(), Value::Null);
    for (k, v) in extra {
        out.insert(k, v);
    }
    Value::Object(out)
}

pub async fn find_enrollments(db: &Db, where_: &str, values: &[Param], live: bool) -> Result<Vec<EnrollmentRow>, Error> {
    let rows = db.query(&format!("SELECT {ENROLLMENT_COLUMNS} FROM {ENROLLMENT_FROM} WHERE e.deleted_at IS NULL AND {where_}"), values).await?;
    let rows: Vec<EnrollmentRow> = rows.iter().map(EnrollmentRow::from_row).collect();
    if live { with_engine_state(db, rows).await } else { Ok(rows) }
}

pub async fn enrollments_here(db: &Db, where_: &str, values: &[Param], live: bool, source_business_id: Option<&str>) -> Result<Vec<EnrollmentRow>, Error> {
    let business = match source_business_id {
        None => "tenancy.sub_account_id()".to_owned(),
        Some(_) => format!("${}::uuid", values.len() + 1),
    };
    let mut params = values.to_vec();
    if let Some(source) = source_business_id {
        params.push(Param::from(source));
    }
    let rows = db
        .query(
            &format!(
                "SELECT {ENROLLMENT_COLUMNS} FROM workflow_enrollments e LEFT JOIN workflows w ON w.account_id = e.account_id AND w.id = e.workflow_id
      WHERE e.deleted_at IS NULL AND e.sub_account_id = {business} AND {where_}"
            ),
            &params,
        )
        .await?;
    let rows: Vec<EnrollmentRow> = rows.iter().map(EnrollmentRow::from_row).collect();
    if live { with_engine_state(db, rows).await } else { Ok(rows) }
}

const RUN_MOVING: &str = "This Enrollment's Record is being merged. The step runs again.";

async fn run_records(db: &Db, row: &EnrollmentRow) -> Result<Vec<String>, Error> {
    let (Some(record_id), Some(record_kind)) = (&row.record_id, &row.record_kind) else { return Ok(Vec::new()) };
    let place = place_of_row(row);
    if record_kind == "contact" {
        let partners = owner_partners_of(db, &place, std::slice::from_ref(record_id)).await?;
        let mut others: Vec<String> = partners.iter().filter(|id| *id != record_id).cloned().collect();
        others.sort();
        let mut out = vec![record_id.clone()];
        out.extend(others);
        return Ok(out);
    }
    if record_kind != "opportunity" {
        return Ok(vec![record_id.clone()]);
    }
    let found = standard_values(db, &place, "opportunity", std::slice::from_ref(record_id), &["contactId".to_owned()], true).await?;
    match found.get(record_id.as_str()).and_then(|v| v.get("contactId")) {
        Some(Value::String(contact_id)) if !contact_id.is_empty() => Ok(vec![record_id.clone(), contact_id.clone()]),
        _ => Ok(vec![record_id.clone()]),
    }
}

pub async fn take_enrollment<F, Fut>(db: &Db, account_id: &str, enrollment_id: &str, writes: F, source_business_id: Option<&str>) -> Result<Option<EnrollmentRow>, Error>
where
    F: Fn(EnrollmentRow) -> Fut,
    Fut: std::future::Future<Output = Result<bool, Error>>,
{
    let where_ = "e.account_id = $1 AND e.id = $2";
    let locked = format!("{where_} FOR UPDATE OF e");
    let writes = &writes;
    let locked = &locked;
    take_again(
        db,
        RUN_MOVING,
        || async move {
            let values = [Param::from(account_id), Param::from(enrollment_id)];
            let Some(seen) = enrollments_here(db, where_, &values, false, source_business_id).await?.into_iter().next() else { return Ok(Taken::Done(None)) };
            let ids = run_records(db, &seen).await?;
            let place = place_of_row(&seen);
            let changes = if writes(seen.clone()).await? { ids.clone() } else { Vec::new() };
            take_records(db, &place, &ids, &changes).await?;
            let Some(row) = enrollments_here(db, locked, &values, false, source_business_id).await?.into_iter().next() else { return Ok(Taken::Done(None)) };
            let now = run_records(db, &row).await?;
            Ok(if now == ids { Taken::Done(Some(row)) } else { Taken::MovedSince })
        },
        None,
    )
    .await
}

fn waiting(kind: &str, until: Option<&str>, reason: &str, request_id: Option<&str>) -> Value {
    json!({ "kind": kind, "until": until, "reason": reason, "requestId": request_id })
}

pub async fn with_engine_state(db: &Db, rows: Vec<EnrollmentRow>) -> Result<Vec<EnrollmentRow>, Error> {
    let active: Vec<&EnrollmentRow> = rows.iter().filter(|r| r.status == "active" && !r.test).collect();
    if active.is_empty() {
        return Ok(rows);
    }
    db.batch("SAVEPOINT engine_state").await?;
    let filter = EnrollmentFilter { ids: Some(active.iter().map(|r| r.id.clone()).collect()), limit: Some(1000), ..EnrollmentFilter::default() };
    let states = match read_enrollments(db, &filter).await {
        Ok(states) => {
            db.batch("RELEASE SAVEPOINT engine_state").await?;
            states
        }
        Err(_) => {
            db.batch("ROLLBACK TO SAVEPOINT engine_state").await?;
            return Ok(rows);
        }
    };
    let by_id: HashMap<String, EnrollmentState> = states.into_iter().map(|s| (s.id.clone(), s)).collect();
    let held_on: Vec<&&EnrollmentRow> = active.iter().filter(|r| r.record_id.is_some() && by_id.get(&r.id).is_some_and(|s| s.status == EnrollmentStatus::Held)).collect();
    let trashed: HashSet<String> = if held_on.is_empty() {
        HashSet::new()
    } else {
        let subs: Vec<String> = held_on.iter().map(|r| r.sub_account_id.clone()).collect();
        let ids: Vec<String> = held_on.iter().map(|r| r.record_id.clone().unwrap_or_default()).collect();
        db.query(
            "SELECT r.id FROM records r JOIN unnest($1::uuid[], $2::uuid[]) AS x(sub, id) ON r.sub_account_id = x.sub AND r.id = x.id
              WHERE r.account_id = $3 AND r.deleted_at IS NOT NULL",
            &[Param::array(&subs), Param::array(&ids), Param::from(held_on[0].account_id.clone())],
        )
        .await?
        .iter()
        .map(|r| r.string("id"))
        .collect()
    };
    Ok(rows
        .into_iter()
        .map(|row| {
            let Some(state) = by_id.get(&row.id) else { return row };
            if row.status != "active" {
                return row;
            }
            let next_run_at = if state.status == EnrollmentStatus::Waiting { state.waiting_until.clone() } else { None };
            let mut waiting_on = row.waiting_on.clone();
            if state.status == EnrollmentStatus::Stopped && state.problem.as_ref().is_some_and(|p| p.code == "approval_required") {
                let problem = state.problem.as_ref();
                waiting_on = waiting("approval", None, problem.map_or("", |p| p.message.as_str()), problem.and_then(|p| p.approval_id.as_deref()));
            } else if state.status == EnrollmentStatus::Stopped {
                waiting_on = waiting("problem", None, state.problem.as_ref().map_or("A step cannot run.", |p| p.message.as_str()), None);
                waiting_on["code"] = json!(state.problem.as_ref().map(|p| &p.code));
            } else if state.status == EnrollmentStatus::Waiting && state.waiting_for.as_ref().is_some_and(|w| w.kind == "approval") {
                let wait = state.waiting_for.as_ref();
                waiting_on = waiting("approval", None, wait.map_or("", |w| w.message.as_str()), wait.map(|w| w.id.as_str()));
            } else if state.status == EnrollmentStatus::Waiting && state.waiting_for.is_some() {
                waiting_on = waiting("provider", state.waiting_until.as_deref(), state.waiting_for.as_ref().map_or("", |w| w.message.as_str()), None);
            } else if state.status == EnrollmentStatus::Held {
                let reason = match &row.record_id {
                    Some(id) if trashed.contains(id) => trashed_reason(row.record_kind.as_deref()),
                    _ => "The workflow is paused.".to_owned(),
                };
                waiting_on = waiting("paused", None, &reason, None);
            }
            EnrollmentRow { waiting_on, next_run_at: Some(next_run_at), ..row }
        })
        .collect())
}

fn by_of(ctx: &Ctx) -> Value {
    json!({ "kind": kind_name(ctx.tenant.principal.kind), "id": ctx.tenant.principal.id })
}

pub async fn end_enrollments(ctx: &Ctx, rows: &[EnrollmentRow], reason: &str) -> Result<Vec<EnrollmentRow>, Error> {
    let db = db_of(ctx)?;
    let by = by_of(ctx);
    let mut out: Vec<EnrollmentRow> = Vec::new();
    for row in rows {
        let mut log = row.log.clone();
        log.push(log_entry(ctx.now(), row.current_step_id.as_deref(), "ended", Some(reason), Obj::new()));
        let updated = db
            .query(
                &format!(
                    "UPDATE workflow_enrollments e SET status = 'ended', ended_at = now(), end_reason = $4, ended_by = $5, waiting_on = NULL, log = $6, row_version = row_version + 1
         FROM workflows w WHERE w.account_id = e.account_id AND w.id = e.workflow_id
          AND e.sub_account_id = $1 AND e.account_id = $2 AND e.id = $3 AND e.status = 'active'
       RETURNING {ENROLLMENT_COLUMNS}"
                ),
                &[Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&row.id), Param::from(reason), Param::json(&by), Param::json(&Value::Array(log))],
            )
            .await?;
        let Some(next) = updated.first().map(EnrollmentRow::from_row) else { continue };
        log_enrollment(ctx, Some(row), &next);
        out.push(next);
    }
    let ids: Vec<String> = out.iter().map(|r| r.id.clone()).collect();
    withdraw_waits(db, &ids, reason).await?;
    let mut detail = Obj::new();
    detail.insert("reason".into(), json!(reason));
    detail.insert("by".into(), by);
    end_in_engine_here(db, &ids, &detail).await?;
    Ok(out)
}

pub async fn withdraw_waits(db: &Db, ids: &[String], reason: &str) -> Result<(), Error> {
    if ids.is_empty() {
        return Ok(());
    }
    db.batch("SAVEPOINT engine_waits").await?;
    let filter = EnrollmentFilter { ids: Some(ids.to_vec()), limit: Some(1000), ..EnrollmentFilter::default() };
    let states = match read_enrollments(db, &filter).await {
        Ok(states) => {
            db.batch("RELEASE SAVEPOINT engine_waits").await?;
            states
        }
        Err(_) => {
            db.batch("ROLLBACK TO SAVEPOINT engine_waits").await?;
            return Ok(());
        }
    };
    for state in states {
        let Some(approval_id) = state.approval_id else { continue };
        db.batch("SAVEPOINT approval_withdraw").await?;
        match withdraw_request(db, &approval_id, &format!("Its Enrollment ended ({reason}), so the step it asks about will not run.")).await {
            Ok(_) => db.batch("RELEASE SAVEPOINT approval_withdraw").await?,
            Err(_) => db.batch("ROLLBACK TO SAVEPOINT approval_withdraw").await?,
        }
    }
    Ok(())
}

pub const MERGED_REASON: &str = "merged";

pub const UNPUBLISHED_REASON: &str = "workflow unpublished";

const MOVING: &str = "SELECT count(*) AS n FROM workflow_enrollments WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3 AND status = 'active' AND deleted_at IS NULL";

pub async fn follow_enrollment_merge(ctx: &Ctx, place: &Place, merge: &RecordMerge) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let moving = enrollments_here(
        db,
        "e.account_id = $1 AND e.record_id = $2 AND e.status = 'active' ORDER BY e.id FOR UPDATE OF e",
        &[Param::from(&place.account_id), Param::from(&merge.merged_id)],
        false,
        None,
    )
    .await?;
    if moving.is_empty() {
        return Ok(());
    }
    let twice = db
        .query(
            "SELECT m.id FROM workflow_enrollments m WHERE m.sub_account_id = $1 AND m.account_id = $2 AND m.record_id = $3 AND m.status = 'active' AND NOT m.test AND EXISTS (
               SELECT 1 FROM workflow_enrollments k WHERE k.sub_account_id = $1 AND k.account_id = $2 AND k.record_id = $4 AND k.workflow_id = m.workflow_id AND k.status = 'active' AND NOT k.test AND k.deleted_at IS NULL
                  AND coalesce(k.about, k.log #>> '{0,input,bookingId}', '') = coalesce(m.about, m.log #>> '{0,input,bookingId}', ''))",
            &[Param::from(&place.sub_account_id), Param::from(&place.account_id), Param::from(&merge.merged_id), Param::from(&merge.kept_id)],
        )
        .await?;
    let twice: HashSet<String> = twice.iter().map(|r| r.string("id")).collect();
    let by = by_of(ctx);
    let mut ended: Vec<String> = Vec::new();
    let mut moved: Vec<String> = Vec::new();
    for row in &moving {
        let values = [Param::from(&place.sub_account_id), Param::from(&place.account_id), Param::from(&row.id)];
        if twice.contains(&row.id) {
            let mut log = row.log.clone();
            log.push(log_entry(ctx.now(), row.current_step_id.as_deref(), "ended", Some(MERGED_REASON), Obj::new()));
            let mut params = values.to_vec();
            params.extend([Param::from(MERGED_REASON), Param::json(&by), Param::json(&Value::Array(log))]);
            db.query(
                "UPDATE workflow_enrollments SET status = 'ended', ended_at = now(), end_reason = $4, ended_by = $5, waiting_on = NULL, log = $6, row_version = row_version + 1
          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                &params,
            )
            .await?;
            ended.push(row.id.clone());
            let next = enrollments_here(db, "e.account_id = $1 AND e.id = $2", &[Param::from(&place.account_id), Param::from(&row.id)], false, None).await?.into_iter().next();
            if let Some(next) = next {
                log_enrollment(ctx, Some(row), &next);
            }
        } else {
            let moves = record_moves(db, &place.account_id, &row.id).await?;
            let mut params = values.to_vec();
            params.push(Param::from(&merge.kept_id));
            db.query("UPDATE workflow_enrollments SET record_id = $4, about = coalesce(about, log #>> '{0,input,bookingId}'), row_version = row_version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &params).await?;
            moved.push(row.id.clone());
            let mv = new_id();
            let before = json!({ "record": { "kind": row.record_kind, "id": merge.merged_id }, "move": mv });
            let after = json!({ "record": { "kind": row.record_kind, "id": merge.kept_id }, "move": mv });
            let mut line = ChangeLine::new(ENROLLMENT_RECORD_KIND, row.id.clone(), before.as_object().cloned(), after.as_object().cloned(), Some(moves), moves + 1);
            line.sub_account = LinePlace::of(Some(row.sub_account_id.clone()));
            ctx.activity.change(line);
        }
    }
    move_enrollment_records(db, &moved, &merge.kept_id).await?;
    withdraw_waits(db, &ended, MERGED_REASON).await?;
    let mut detail = Obj::new();
    detail.insert("reason".into(), json!(MERGED_REASON));
    detail.insert("by".into(), by);
    end_in_engine_here(db, &ended, &detail).await?;
    Ok(())
}

pub const ENROLLMENT_RECORD_KIND: &str = "workflow-enrollment-record";

async fn record_moves(db: &Db, account_id: &str, enrollment_id: &str) -> Result<i64, Error> {
    let rows = db
        .query("SELECT max(version_after)::text AS n FROM activity_log_lines WHERE account_id = $1 AND record_kind = $2 AND record_id = $3", params![account_id, ENROLLMENT_RECORD_KIND, enrollment_id])
        .await?;
    Ok(rows.first().and_then(|r| r.str("n")).and_then(|n| n.parse::<f64>().ok()).map_or(0, |n| n as i64))
}

pub async fn came_by_merge(db: &Db, account_id: &str, enrollment_id: &str, record_id: &str) -> Result<bool, Error> {
    let first = db
        .query(
            "SELECT before FROM activity_log_lines WHERE account_id = $1 AND record_kind = $2 AND record_id = $3 ORDER BY version_after, line LIMIT 1",
            params![account_id, ENROLLMENT_RECORD_KIND, enrollment_id],
        )
        .await?;
    Ok(first.first().is_some_and(|line| record_line_id(&line.value("before")).is_some_and(|id| id != record_id)))
}

pub async fn owner_was_given(db: &Db, account_id: &str, record_id: &str, owner_id: &str) -> Result<bool, Error> {
    let added = db
        .execute(
            "SELECT 1 FROM activity_log_lines l JOIN activity_log a ON a.account_id = l.account_id AND a.id = l.entry_id
              WHERE l.account_id = $1 AND l.record_id = $2 AND l.version_before IS NULL AND l.after ->> 'ownerId' = $3 AND coalesce(a.on_behalf_of, a.principal_id) = $3
                AND NOT EXISTS (SELECT 1 FROM workflow_enrollments e WHERE e.account_id = l.account_id AND e.sub_account_id = l.sub_account_id AND e.record_id = l.record_id
                                 AND e.log @> jsonb_build_array(jsonb_build_object('input', jsonb_build_object('ownerId', $3::text))))",
            params![account_id, record_id, owner_id],
        )
        .await?;
    Ok(added == 0)
}

fn record_line_id(value: &Value) -> Option<&str> {
    value.get("record").filter(|r| r.is_object()).and_then(|r| r.get("id")).and_then(Value::as_str)
}

struct Move {
    from: String,
    to: String,
}

async fn record_moves_of(db: &Db, account_id: &str, enrollment_id: &str, was: &Value) -> Result<Vec<Move>, Error> {
    let rows = db
        .query(
            "SELECT before, after FROM activity_log_lines WHERE account_id = $1 AND record_kind = $2 AND record_id = $3 ORDER BY version_after, line",
            params![account_id, ENROLLMENT_RECORD_KIND, enrollment_id],
        )
        .await?;
    let told: Vec<(Value, String, String)> = rows
        .iter()
        .filter_map(|row| {
            let before = row.value("before");
            let after = row.value("after");
            let from = record_line_id(&before)?.to_owned();
            let to = record_line_id(&after)?.to_owned();
            Some((before.get("move").cloned().unwrap_or(Value::Null), from, to))
        })
        .collect();
    if let Some(Value::String(mv)) = was.get("move") {
        return Ok(told.into_iter().filter(|(m, _, _)| m.as_str() == Some(mv.as_str())).take(1).map(|(_, from, to)| Move { from, to }).collect());
    }
    let was_id = record_line_id(was).unwrap_or("");
    let unnamed: Vec<&(Value, String, String)> = told.iter().filter(|(m, _, _)| !m.is_string()).collect();
    let mut moves: Vec<Move> = Vec::new();
    for left in unnamed.iter().filter(|(_, _, to)| to == was_id).rev() {
        let first = unnamed.iter().find(|(_, from, to)| (*from == left.1 && *to == left.2) || (*from == left.2 && *to == left.1));
        if let Some((_, from, to)) = first {
            if !moves.iter().any(|m| m.from == *from && m.to == *to) {
                moves.push(Move { from: from.clone(), to: to.clone() });
            }
        }
    }
    Ok(moves)
}

async fn moved_back(db: &Db, place: &Place, enrollment_id: &str, was: &Value) -> Result<Option<String>, Error> {
    let moves = record_moves_of(db, &place.account_id, enrollment_id, was).await?;
    if moves.is_empty() {
        return Ok(None);
    }
    let now = db
        .query("SELECT record_id FROM workflow_enrollments WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![&place.sub_account_id, &place.account_id, enrollment_id])
        .await?;
    let was_id = record_line_id(was).unwrap_or("");
    if now.first().and_then(|r| r.str("record_id")).as_deref() != Some(was_id) {
        return Ok(None);
    }
    let mut ids: Vec<String> = Vec::new();
    for m in &moves {
        for id in [&m.from, &m.to] {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
    }
    let found = find_records(db, place, &ids, false).await?;
    let live = |id: &str| -> bool { found.get(id).is_some_and(|r| r.deleted_at.is_none()) };
    for own in &moves {
        let to = if was_id == own.to { &own.from } else { &own.to };
        if !live(to) {
            continue;
        }
        if *to == own.to && live(&own.from) {
            continue;
        }
        return Ok(Some(to.clone()));
    }
    Ok(None)
}

pub struct EnrollmentRecordUndo;

#[async_trait]
impl RecordUndoTarget for EnrollmentRecordUndo {
    fn judges_itself(&self) -> bool {
        true
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let rows = db.query("SELECT 1 FROM workflow_enrollments WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", params![&place.sub_account_id, &place.account_id, record_id]).await?;
        if rows.is_empty() {
            return Ok(None);
        }
        Ok(Some(record_moves(db, &place.account_id, record_id).await?))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, _state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        Ok(Restored { version: record_moves(db, &place.account_id, record_id).await? + 1, ..Restored::default() })
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let db = db_of(ctx)?;
        for item in items {
            let Some(was) = item.was.as_ref().filter(|w| record_line_id(w).is_some()) else { continue };
            let Some(to) = moved_back(db, place, &item.record_id, was).await? else { continue };
            db.query(
                "UPDATE workflow_enrollments SET record_id = $4, row_version = row_version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                params![&place.sub_account_id, &place.account_id, &item.record_id, &to],
            )
            .await?;
            move_enrollment_records(db, std::slice::from_ref(&item.record_id), &to).await?;
            follow_trash(db, place, &[], std::slice::from_ref(&to)).await?;
        }
        Ok(())
    }
}

fn is_state(value: &Value) -> bool {
    matches!(value, Value::Object(map) if map.contains_key("status") && map.contains_key("log"))
}

fn version_from(rows: &[Row]) -> i64 {
    rows.first().and_then(|r| r.i64("row_version")).unwrap_or(0)
}

fn refused(message: &str, field: &str) -> Error {
    ToolError::new(ErrorCode::InvalidInput, message).with_fields(vec![FieldProblem::new("entryId", field)]).into()
}

pub struct EnrollmentUndo;

#[async_trait]
impl RecordUndoTarget for EnrollmentUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let rows = db
            .query("SELECT row_version FROM workflow_enrollments WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", params![&place.sub_account_id, &place.account_id, record_id])
            .await?;
        Ok(rows.first().and_then(|r| r.i64("row_version")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let values = [Param::from(&place.sub_account_id), Param::from(&place.account_id), Param::from(record_id)];
        let with = |extra: Vec<Param>| -> Vec<Param> {
            let mut out = values.to_vec();
            out.extend(extra);
            out
        };
        if state.is_null() {
            let found = db.query("SELECT log FROM workflow_enrollments WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &values).await?;
            let log = found.first().map(|r| r.value("log")).unwrap_or(Value::Null);
            if log.as_array().is_some_and(|l| l.iter().any(|e| e.get("stepId").is_some_and(|s| !s.is_null()))) {
                return Err(refused("This Enrollment has already run steps, so its enrolment cannot be undone; remove the Record from the workflow instead.", "The Enrollment already ran steps; remove it instead."));
            }
            let rows = db
                .query("UPDATE workflow_enrollments SET deleted_at = now(), row_version = row_version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING row_version", &values)
                .await?;
            let ids = [record_id.to_owned()];
            withdraw_waits(db, &ids, "enrolment undone").await?;
            let mut detail = Obj::new();
            detail.insert("reason".into(), json!("enrolment undone"));
            end_in_engine_here(db, &ids, &detail).await?;
            return Ok(Restored { version: version_from(&rows), ..Restored::default() });
        }
        if !is_state(state) {
            return Err(Error::other("not an Enrollment line"));
        }
        db.query("UPDATE workflow_enrollments SET deleted_at = NULL WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &values).await?;
        let now = db.query("SELECT status, end_reason FROM workflow_enrollments WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &values).await?;
        let now_status = now.first().map(|r| r.string("status"));
        let now_reason = now.first().and_then(|r| r.str("end_reason"));
        let status = state.get("status").and_then(Value::as_str).unwrap_or("");
        let record = state.get("record").filter(|r| !r.is_null());
        let now_active = now_status.as_deref() == Some("active");
        if status == "active" && !now_active && now_reason.as_deref() == Some(MERGED_REASON) && record.is_some() {
            let record = record.unwrap_or(&Value::Null);
            let rows = db
                .query(
                    "UPDATE workflow_enrollments SET record_kind = $4, record_id = $5, row_version = row_version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING row_version",
                    &with(vec![Param::from(record.get("kind").and_then(Value::as_str).map(str::to_owned)), Param::from(record.get("id").and_then(Value::as_str).map(str::to_owned))]),
                )
                .await?;
            return Ok(Restored { version: version_from(&rows), ..Restored::default() });
        }
        if status == "active" && !now_active && now_reason.as_deref() == Some(UNPUBLISHED_REASON) {
            let rows = db.query("UPDATE workflow_enrollments SET row_version = row_version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING row_version", &values).await?;
            let was = was.and_then(Value::as_object).cloned();
            return Ok(Restored { version: version_from(&rows), put: Some(Put { before: was.clone(), after: was }), ..Restored::default() });
        }
        if status == "active" && !now_active {
            return Err(refused(
                "An Enrollment that ended cannot be resumed; enrol the Record in the workflow again to start it from the beginning.",
                "An ended Enrollment cannot be resumed; enrol the Record again instead.",
            ));
        }
        let at = db.query("SELECT current_step_id FROM workflow_enrollments WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &values).await?;
        let current = state.get("currentStepId").and_then(Value::as_str);
        if let Some(current) = current
            && status == "active"
            && now_active
            && at.first().and_then(|r| r.str("current_step_id")).as_deref() != Some(current)
        {
            let kind = state.get("waitingOn").and_then(|w| w.get("kind")).and_then(Value::as_str);
            let log = state.get("log").and_then(Value::as_array).cloned().unwrap_or_default();
            let waits: Vec<&Value> = log.iter().filter(|e| step_id_of(e) == Some(current) && e.get("outcome").and_then(Value::as_str) == Some("waiting")).collect();
            let acted = waits.iter().any(|e| e.get("messageId").is_some_and(|m| !m.is_null())) || (kind == Some("paused") && !waits.iter().any(|e| holds_kept_answer(e.get("output"))));
            let again = matches!(kind, None | Some("wait" | "send-window" | "problem" | "paused")) && !acted;
            let back = if again { move_enrollments_by_hand(db, &[record_id.to_owned()], current).await? } else { Vec::new() };
            if back.is_empty() {
                return Err(refused(
                    "This move cannot be undone: the step the Enrollment left had already asked or sent something, or a step of it is running now. Move the Enrollment to the step again instead.",
                    "The move cannot be undone; move the Enrollment again instead.",
                ));
            }
        }
        let waiting_on = state.get("waitingOn").filter(|w| !w.is_null());
        let ended_by = state.get("endedBy").filter(|w| !w.is_null());
        let text = |key: &str| state.get(key).and_then(Value::as_str).map(str::to_owned);
        let rows = db
            .query(
                "UPDATE workflow_enrollments SET status = $4, current_step_id = $5, waiting_on = $6, ended_at = $7, end_reason = $8, ended_by = $9, log = $10,
          record_kind = coalesce($11, record_kind), record_id = coalesce($12::uuid, record_id), row_version = row_version + 1
        WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING row_version",
                &with(vec![
                    Param::from(status),
                    Param::from(text("currentStepId")),
                    waiting_on.map_or(Param::from(None::<String>), Param::json),
                    Param::from(text("endedAt")),
                    Param::from(text("endReason")),
                    ended_by.map_or(Param::from(None::<String>), Param::json),
                    Param::json(state.get("log").unwrap_or(&Value::Null)),
                    Param::from(record.and_then(|r| r.get("kind")).and_then(Value::as_str).map(str::to_owned)),
                    Param::from(record.and_then(|r| r.get("id")).and_then(Value::as_str).map(str::to_owned)),
                ]),
            )
            .await?;
        Ok(Restored { version: version_from(&rows), ..Restored::default() })
    }
}

pub fn undo_targets() -> Vec<(&'static str, Arc<dyn RecordUndoTarget>)> {
    vec![(ENROLLMENT_KIND, Arc::new(EnrollmentUndo)), (ENROLLMENT_RECORD_KIND, Arc::new(EnrollmentRecordUndo))]
}

pub fn enrollment_kind_hooks() -> KindHooks {
    KindHooks {
        logged_as: Some(Arc::new(|ctx: Ctx, place: Place, snapshot: Value, hidden: BTreeSet<String>| Box::pin(async move { enrollment_logged_as(&ctx, &place, snapshot, &hidden).await }))),
        merged: Some(Arc::new(|ctx: Ctx, place: Place, merge: RecordMerge| Box::pin(async move { follow_enrollment_merge(&ctx, &place, &merge).await }))),
        merge_check: Some(Arc::new(|ctx: Ctx, place: Place, merge: RecordMerge| Box::pin(async move { count_moves(&ctx, &place, &merge, &[("workflows", MOVING)]).await }))),
        followers: Some(Arc::new(|db: Db, place: Place, moved: Vec<TrashMove>| Box::pin(async move { enrollments_following_records(&db, &place, &moved).await }))),
        before_undo_lock: Some(Arc::new(|db: Db, place: Place, lines: Vec<UndoLine>| Box::pin(async move { plan_trash_follow_for_undo(&db, &place, &lines).await }))),
        ..KindHooks::default()
    }
}
