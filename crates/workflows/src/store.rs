// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use async_trait::async_trait;
use base64::Engine;
use madops_base::context::{BusinessEventInput, ChangeLine, CheckFor, CheckedFor, Ctx, Place as LinePlace};
use madops_base::db::{Db, Param, Row, database_now};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::json::js_cmp;
use madops_base::params;
use madops_base::record::references::limited_to_others;
use madops_base::record::state::{Put, RecordUndoTarget, Restored, UndoItem};
use madops_base::record::util::{ACCOUNT_PLAN_LIMIT, refuse_undo_past_account_plan, require_account_plan_room};
use madops_base::record::Place;
use madops_base::seams::engine::{PublishInput, PublisherGrant, hold_enrollments, kept_publisher, publish_workflow_version, put_back_workflow_version, resume_enrollments, set_trigger_events, unpublish_workflow};
use madops_base::permission::{AppInstall, RoleRef, Source};
use madops_base::tenant::{INTERNAL_AGENTS, Principal, PrincipalKind, TenantContext};
use madops_base::tool::RoleAction;
use madops_base::visibility::{PublishedLimits, RecordVisibility};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::contracts::recorded_contracts;
use crate::definition::{live_bindings, public_binding, same, same_work, steps_of, triggers_of, upgraded};
use crate::inbound::{Proof, sync_hook_connections};
use crate::js::Obj;
use crate::listen::heard_types;
use crate::pause_history::{PauseCause, keep_pause};
use crate::pauses::{held_by_range, running_range_of};
use crate::points::{before_change, edited};
use crate::program::{Pinned, engine_program};
use crate::renew::take_along;
use crate::schemas::DEFINITION;
use crate::timed::{keep_timed, place_zone_of, timed_now};

pub const WORKFLOW_KIND: &str = "workflow";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    pub account_id: String,
    pub sub_account_id: Option<String>,
}

pub fn scope_of(ctx: &Ctx) -> Scope {
    Scope { account_id: ctx.tenant.account_id.clone(), sub_account_id: ctx.tenant.sub_account_id.clone() }
}

pub fn db_of(ctx: &Ctx) -> Result<&Db, Error> {
    ctx.db.as_ref().ok_or_else(|| Error::other("Workflows tools run on the database; give the runtime one."))
}

pub fn not_found() -> ToolError {
    ToolError::new(ErrorCode::NotFound, "Not found.")
}

pub fn invalid(path: impl Into<String>, message: impl Into<String>) -> ToolError {
    let message = message.into();
    ToolError::new(ErrorCode::InvalidInput, message.clone()).with_fields(vec![FieldProblem::new(path, message)])
}

pub fn forbidden(message: impl Into<String>, path: Option<&str>) -> ToolError {
    let message = message.into();
    let error = ToolError::new(ErrorCode::Forbidden, message.clone());
    match path.filter(|p| !p.is_empty()) {
        Some(path) => error.with_fields(vec![FieldProblem::new(path, message)]),
        None => error,
    }
}

const UNREADABLE: &str = "a stored workflow definition does not parse";

pub fn readable<T>(read: Result<T, Error>) -> Result<Option<T>, Error> {
    match read {
        Err(Error::Other(why)) if why.starts_with(UNREADABLE) => Ok(None),
        read => read.map(Some),
    }
}

pub fn parse_definition_value(raw: &Value) -> Result<Value, Error> {
    DEFINITION.parse(&upgraded(raw)).map_err(|issues| Error::other(format!("{UNREADABLE}: {}", issues.iter().map(|i| i.message.clone()).collect::<Vec<_>>().join("; "))))
}

fn draft_of(row: &WorkflowRow) -> Result<Value, Error> {
    Ok(readable(parse_definition_value(&row.draft))?.unwrap_or_else(|| row.draft.clone()))
}

pub fn opt_str(row: &Row, column: &str) -> Option<String> {
    match row.value(column) {
        Value::String(s) => Some(s),
        Value::Null => None,
        other => Some(crate::js::text(Some(&other))),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkflowRow {
    pub account_id: String,
    pub sub_account_id: Option<String>,
    pub id: String,
    pub name: String,
    pub type_: String,
    pub folder_id: Option<String>,
    pub status: String,
    pub live_version: Option<i64>,
    pub revision: i64,
    pub draft: Value,
    pub draft_by: Vec<Value>,
    pub step_revisions: Value,
    pub bindings: Vec<Value>,
    pub notes: Value,
    pub inbound: Obj,
    pub shared: Value,
    pub version: i64,
    pub created_at: String,
    pub deleted_at: Option<String>,
}

impl WorkflowRow {
    pub fn from_row(row: &Row) -> Self {
        WorkflowRow {
            account_id: row.string("account_id"),
            sub_account_id: opt_str(row, "sub_account_id"),
            id: row.string("id"),
            name: row.string("name"),
            type_: row.string("type"),
            folder_id: opt_str(row, "folder_id"),
            status: row.string("status"),
            live_version: row.i64("live_version"),
            revision: row.i64("revision").unwrap_or(0),
            draft: row.value("draft"),
            draft_by: row.value("draft_by").as_array().cloned().unwrap_or_default(),
            step_revisions: row.value("step_revisions"),
            bindings: row.value("bindings").as_array().cloned().unwrap_or_default(),
            notes: row.value("notes"),
            inbound: row.value("inbound").as_object().cloned().unwrap_or_default(),
            shared: row.value("shared"),
            version: row.i64("version").unwrap_or(0),
            created_at: row.string("created_at"),
            deleted_at: opt_str(row, "deleted_at"),
        }
    }

    pub fn scope(&self) -> Scope {
        Scope { account_id: self.account_id.clone(), sub_account_id: self.sub_account_id.clone() }
    }
}

pub const COLUMNS: &str = "account_id, sub_account_id, id, name, type, folder_id, status, live_version, revision, draft, draft_by, step_revisions, bindings, notes, inbound, shared, version, created_at, deleted_at";

pub fn fingerprint(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect::<String>()[..12].to_owned()
}

pub fn sorted_keys(map: &Obj) -> Vec<String> {
    let mut keys: Vec<String> = map.keys().cloned().collect();
    keys.sort_by(|a, b| js_cmp(a, b));
    keys
}

pub fn state_of(row: &WorkflowRow) -> Result<Value, Error> {
    let keys = sorted_keys(&row.inbound);
    let addresses: Map<String, Value> = keys.iter().map(|id| (id.clone(), json!(fingerprint(row.inbound[id].get("token").and_then(Value::as_str).unwrap_or(""))))).collect();
    Ok(json!({
        "name": row.name,
        "type": row.type_,
        "folderId": row.folder_id,
        "status": row.status,
        "liveVersion": row.live_version,
        "revision": row.revision,
        "draft": draft_of(row)?,
        "stepRevisions": row.step_revisions,
        "bindings": row.bindings,
        "notes": row.notes,
        "inboundTriggers": keys,
        "inboundAddresses": addresses,
        "deletedAt": row.deleted_at,
    }))
}

pub async fn find_workflow(db: &Db, scope: &Scope, id: &str, lock: bool, trash: bool) -> Result<Option<WorkflowRow>, Error> {
    let sql = format!(
        "SELECT {COLUMNS} FROM workflows WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND id = $3 {}",
        if lock { "FOR UPDATE" } else { "" }
    );
    let rows = db.query(&sql, params![&scope.account_id, scope.sub_account_id.as_deref(), id]).await?;
    let Some(row) = rows.first().map(WorkflowRow::from_row) else { return Ok(None) };
    if row.deleted_at.is_some() && !trash {
        return Ok(None);
    }
    Ok(Some(row))
}

pub async fn workflow_or_404(db: &Db, scope: &Scope, id: &str, lock: bool, trash: bool) -> Result<WorkflowRow, Error> {
    find_workflow(db, scope, id, lock, trash).await?.ok_or_else(|| not_found().into())
}

#[derive(Clone, Debug, Default)]
pub struct Change {
    pub name: Option<String>,
    pub type_: Option<String>,
    pub folder_id: Option<Option<String>>,
    pub status: Option<String>,
    pub live_version: Option<Option<i64>>,
    pub draft: Option<Value>,
    pub replaces: bool,
    pub draft_by: Option<Vec<Value>>,
    pub bindings: Option<Vec<Value>>,
    pub notes: Option<Value>,
    pub inbound: Option<Obj>,
    pub deleted_at: Option<Option<String>>,
    pub why: Option<PauseCause>,
    pub puts_back: Option<i64>,
    pub runs_on: bool,
}

fn runs(status: &str, live_version: Option<i64>, deleted_at: Option<&str>) -> bool {
    deleted_at.is_none() && live_version.is_some() && (status == "published" || status == "paused")
}

pub fn row_runs(row: &WorkflowRow) -> bool {
    runs(&row.status, row.live_version, row.deleted_at.as_deref())
}

pub async fn refuse_unseen(ctx: &Ctx, scope: &Scope, definitions: String, counts: impl Fn(&str, &String) -> bool) -> Result<(), Error> {
    let named = definitions.to_ascii_lowercase();
    match limited_to_others(ctx, &scope.account_id, scope.sub_account_id.as_deref()).await?.iter().find(|(what, id)| named.contains(id.as_str()) && counts(what, id)) {
        Some((what, _)) => Err(forbidden(format!("This Workflow uses a {what} you can't see. Ask somebody who sees it to change it."), None).into()),
        None => Ok(()),
    }
}

pub async fn save_workflow(ctx: &Ctx, row: &WorkflowRow, mut change: Change) -> Result<WorkflowRow, Error> {
    let db = db_of(ctx)?;
    if let Some(draft) = &change.draft {
        refuse_unseen(ctx, &row.scope(), format!("{} {draft}", row.draft), |_, _| true).await?;
        if !same_work(draft, &draft_of(row)?) {
            before_change(ctx, db, row, change.replaces).await?;
            change.draft_by = Some(edited(&row.draft_by, &ctx.tenant.principal, ctx.now()));
        }
    }
    let status = change.status.clone().unwrap_or_else(|| row.status.clone());
    let live_version = change.live_version.unwrap_or(row.live_version);
    let deleted_at = change.deleted_at.clone().unwrap_or_else(|| row.deleted_at.clone());
    if !row_runs(row) && runs(&status, live_version, deleted_at.as_deref()) {
        require_active_workflow_room(ctx, db, row).await?;
    }
    let place_zone = if change.status.is_some() || change.live_version.is_some() { place_zone_of(ctx).await? } else { None };
    let next = write_row(db, row, change, place_zone.as_deref(), false, ctx.now()).await?;
    log_workflow(ctx, Some(row), &next)?;
    Ok(next)
}

pub fn items_of(definition: &Value) -> Vec<Value> {
    let mut items = steps_of(definition);
    items.extend(triggers_of(definition));
    items
}

fn revised(row: &WorkflowRow, old: &Value, draft: &Value) -> Obj {
    let mut revisions: Obj = row.step_revisions.as_object().cloned().unwrap_or_default();
    let (before, after) = (items_of(old), items_of(draft));
    for item in before.iter().chain(&after) {
        let find = |items: &[Value]| items.iter().find(|i| i.get("id") == item.get("id")).cloned();
        if !same(find(&before).as_ref(), find(&after).as_ref()) {
            revisions.insert(item.get("id").and_then(Value::as_str).unwrap_or("").to_owned(), json!(row.revision + 1));
        }
    }
    revisions
}

fn random_token(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    rand::fill(&mut buffer[..]);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buffer)
}

pub fn with_hooks(draft: &Value, inbound: &Obj) -> Obj {
    let mut out = inbound.clone();
    for trigger in draft.get("triggers").and_then(Value::as_array).cloned().unwrap_or_default() {
        let id = trigger.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
        if trigger.get("kind").and_then(Value::as_str) != Some("inbound-webhook") || out.get(&id).is_some_and(madops_base::js::truthy) {
            continue;
        }
        let signed = match Proof::asked_by(&trigger) {
            Proof::Header(_) => continue,
            proof => proof == Proof::Signed,
        };
        out.insert(id, json!({ "token": random_token(24), "secret": if signed { json!(random_token(32)) } else { Value::Null } }));
    }
    out
}

pub async fn write_row(db: &Db, row: &WorkflowRow, change: Change, place_zone: Option<&str>, zone_unread: bool, at: i64) -> Result<WorkflowRow, Error> {
    let old = draft_of(row)?;
    let as_stored = change.draft.is_none() && readable(parse_definition_value(&row.draft))?.is_none();
    let draft = change.draft.clone().unwrap_or_else(|| old.clone());
    let bindings = change.bindings.as_deref().unwrap_or(&row.bindings);
    let bindings = if as_stored { bindings.to_vec() } else { live_bindings(&draft, bindings) };
    let place = row.sub_account_id.as_ref().map(|sub| Place::new(sub.clone(), row.account_id.clone()));
    let range = match &place {
        Some(place) if change.status.as_deref() == Some("published") && row.status != "published" => running_range_of(db, place, &row.id, timed_now()).await?,
        _ => None,
    };
    if let (Some(place), Some(range)) = (&place, &range) {
        held_by_range(db, place, &range.id, &row.id).await?;
    }
    let inbound = change.inbound.as_ref().unwrap_or(&row.inbound);
    let inbound = if as_stored { inbound.clone() } else { with_hooks(&draft, inbound) };
    let inbound = sync_hook_connections(db, &row.inbound, &inbound).await?;
    let status = if range.is_some() { "paused".to_owned() } else { change.status.clone().unwrap_or_else(|| row.status.clone()) };
    let sql = format!(
        "UPDATE workflows SET name = $4, type = $5, folder_id = $6, status = $7, live_version = $8, revision = revision + $9, draft = $10,
            step_revisions = $11, bindings = $12, notes = $13, inbound = $14, deleted_at = $15, draft_by = $17, version = version + 1
      WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND id = $3 AND version = $16::bigint
      RETURNING {COLUMNS}"
    );
    let rows = db
        .query(
            &sql,
            &[
                Param::from(row.account_id.clone()),
                Param::from(row.sub_account_id.clone()),
                Param::from(row.id.clone()),
                Param::from(change.name.clone().unwrap_or_else(|| row.name.clone())),
                Param::from(change.type_.clone().unwrap_or_else(|| row.type_.clone())),
                Param::from(change.folder_id.clone().unwrap_or_else(|| row.folder_id.clone())),
                Param::from(status),
                Param::from(change.live_version.unwrap_or(row.live_version).map(|v| v.to_string())),
                Param::from(if same_work(&draft, &old) { "0" } else { "1" }),
                Param::json(&draft),
                Param::json(&Value::Object(revised(row, &old, &draft))),
                Param::json(&Value::Array(bindings)),
                Param::json(change.notes.as_ref().unwrap_or(&row.notes)),
                Param::json(&Value::Object(inbound)),
                Param::from(change.deleted_at.clone().unwrap_or_else(|| row.deleted_at.clone())),
                Param::from(row.version.to_string()),
                Param::json(&Value::Array(change.draft_by.clone().unwrap_or_else(|| row.draft_by.clone()))),
            ],
        )
        .await?;
    let next = rows.first().map(WorkflowRow::from_row).ok_or_else(|| Error::other("the workflow changed since it was read, so nothing was saved: lock it, then read it"))?;
    let why = match &range {
        Some(range) => Some(PauseCause::Schedule { range_id: range.id.clone() }),
        None => change.why.clone(),
    };
    keep_pause(db, row, &next, why.as_ref(), at).await?;
    sync_engine(db, row, &next, change.puts_back, change.runs_on, place_zone, zone_unread).await?;
    Ok(next)
}

fn grant_of(publisher: &Publisher) -> Option<PublisherGrant> {
    INTERNAL_AGENTS.iter().chain([&PrincipalKind::App]).find(|kind| kind.as_str() == publisher.kind).map(|kind| PublisherGrant { kind: *kind, id: publisher.id.clone() })
}

async fn require_active_workflow_room(ctx: &Ctx, db: &Db, row: &WorkflowRow) -> Result<(), Error> {
    let (account, sub) = (row.account_id.clone(), row.sub_account_id.clone());
    require_account_plan_room(ctx, "active-workflows", "id", || async move {
        let found = db
            .query(
                "SELECT count(*)::int AS n FROM workflows
        WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND deleted_at IS NULL AND live_version IS NOT NULL AND status IN ('published', 'paused')",
                params![account, sub],
            )
            .await?;
        Ok(found.first().and_then(|r| r.i64("n")).unwrap_or(0))
    })
    .await
}

pub fn role_ref_of(role: &Value) -> Result<RoleRef, Error> {
    if let Some(built_in) = role.get("builtIn").and_then(Value::as_str) {
        return Ok(RoleRef::BuiltIn(built_in.to_owned()));
    }
    if let Some(role_id) = role.get("roleId").and_then(Value::as_str) {
        return Ok(RoleRef::RoleId(role_id.to_owned()));
    }
    Err(Error::other("the publisher's role is not a Role"))
}

pub async fn limits_now(db: &Db, definition: &Value) -> Result<PublishedLimits, Error> {
    let named = definition.to_string().to_ascii_lowercase();
    let limited = db.query("SELECT kind, id FROM engine.limited_now()", &[]).await?;
    let hidden = limited.iter().filter(|r| r.string("kind") == "pipeline" || !named.contains(&r.string("id"))).map(|r| r.string("id")).collect();
    Ok(PublishedLimits { at: database_now(db).await?, hidden })
}

pub async fn limits_running(db: &Db, row: &WorkflowRow) -> Result<Option<PublishedLimits>, Error> {
    let sql = "SELECT definition -> 'builder' -> 'limits' AS limits, published_at FROM engine.workflow_version WHERE account_id = $1 AND workflow_id = $2 ORDER BY version DESC LIMIT 1";
    let rows = db.query(sql, params![&row.account_id, &row.id]).await?;
    Ok(rows.first().map(|r| serde_json::from_value(r.value("limits")).unwrap_or_else(|_| PublishedLimits { at: r.ms("published_at").unwrap_or(0), hidden: Vec::new() })))
}

async fn sync_engine(db: &Db, before: &WorkflowRow, after: &WorkflowRow, puts_back: Option<i64>, runs_on: bool, place_zone: Option<&str>, zone_unread: bool) -> Result<(), Error> {
    let scope = after.scope();
    if row_runs(after) && (!row_runs(before) || before.live_version != after.live_version) {
        let version = match after.live_version {
            Some(number) => version_of(db, &after.account_id, &after.id, number).await?,
            None => None,
        };
        let publisher = publisher_of(db, &scope).await?;
        let kept = if publisher.kind == "system" { kept_publisher(db, &after.id).await? } else { None };
        let authority: Option<(RoleRef, Option<String>, Option<PublisherGrant>)> = match kept {
            Some(kept) => Some((kept.publisher_role, kept.publisher_user_id, kept.publisher_grant)),
            None if publisher.role.is_null() => None,
            None => {
                let user = if publisher.kind == "user" { Some(publisher.id.clone()) } else { publisher.on_behalf_of.clone() };
                Some((role_ref_of(&publisher.role)?, user, grant_of(&publisher)))
            }
        };
        let (Some(version), Some((role, user, grant))) = (version, authority) else {
            unpublish_workflow(db, &after.id).await?;
            return Ok(());
        };
        if version.publisher_role.is_null() {
            unpublish_workflow(db, &after.id).await?;
            return Ok(());
        }
        let definition = parse_definition_value(&version.definition)?;
        let contracts = recorded_contracts(&version.contracts, &definition);
        let kept = if runs_on { limits_running(db, after).await? } else { None };
        let limits = match kept {
            Some(kept) => kept,
            None => limits_now(db, &definition).await?,
        };
        if let Some(number) = puts_back {
            put_back_workflow_version(db, &after.id, number, &after.type_, &limits).await?;
        } else {
            let program = engine_program(&definition, &contracts, Some(&Pinned { type_: after.type_.clone(), sub_account_id: after.sub_account_id.clone(), pins: version.pins.clone(), limits: Some(limits), ..Pinned::default() }))?;
            let input = PublishInput { workflow_id: Some(after.id.clone()), definition: program, publisher_role: role, publisher_user_id: user, publisher_grant: grant };
            publish_workflow_version(&crate::platform().seams, db, &input).await?;
        }
        take_along(db, after, &definition, place_zone).await?;
        set_trigger_events(db, &after.id, &heard_types(&definition)).await?;
        keep_timed(db, &scope, &after.id, Some(&definition), place_zone, zone_unread).await?;
    } else if row_runs(before) && !row_runs(after) {
        unpublish_workflow(db, &after.id).await?;
        keep_timed(db, &scope, &after.id, None, None, false).await?;
    }
    if before.status != after.status && (after.status == "paused" || before.status == "paused") {
        let out_of_trash = if after.status == "paused" {
            ""
        } else {
            " AND (e.test OR NOT EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = e.sub_account_id AND r.account_id = e.account_id AND r.id = e.record_id AND r.deleted_at IS NOT NULL))"
        };
        let sql = format!("SELECT e.id FROM workflow_enrollments e WHERE e.account_id = $1 AND e.workflow_id = $2 AND e.status = 'active' AND e.deleted_at IS NULL{out_of_trash}");
        let rows = db.query(&sql, params![&after.account_id, &after.id]).await?;
        let ids: Vec<String> = rows.iter().map(|r| r.string("id")).collect();
        if after.status == "paused" {
            hold_enrollments(db, &ids).await?;
        } else if after.status == "published" {
            resume_enrollments(db, &ids).await?;
        }
    }
    Ok(())
}

pub fn log_workflow(ctx: &Ctx, before: Option<&WorkflowRow>, after: &WorkflowRow) -> Result<(), Error> {
    let before_state = match before {
        Some(row) => Some(state_of(row)?.as_object().cloned().unwrap_or_default()),
        None => None,
    };
    let after_state = state_of(after)?.as_object().cloned().unwrap_or_default();
    let mut line = ChangeLine::new(WORKFLOW_KIND, after.id.clone(), before_state, Some(after_state), before.map(|b| b.version), after.version);
    line.sub_account = LinePlace::of(after.sub_account_id.clone());
    ctx.activity.change(line);
    saved_event(ctx, &after.id, after.sub_account_id.as_deref(), &after.status, &after.created_at, after.deleted_at.is_some());
    Ok(())
}

pub const WORKFLOW_SAVED: &str = "workflows.workflow.saved";

pub fn saved_event(ctx: &Ctx, id: &str, sub_account_id: Option<&str>, status: &str, created_at: &str, deleted: bool) {
    let Some(sub) = sub_account_id else { return };
    let data = json!({ "workflowId": id, "status": status, "createdAt": created_at, "deleted": deleted });
    let mut event = BusinessEventInput::new(WORKFLOW_SAVED, data.as_object().cloned().unwrap_or_default());
    event.sub_account = LinePlace::SubAccount(sub.to_owned());
    ctx.activity.event(event);
}

pub struct NewWorkflow {
    pub name: String,
    pub type_: String,
    pub folder_id: Option<String>,
    pub draft: Value,
    pub bindings: Vec<Value>,
    pub notes: Option<Value>,
}

pub fn empty_notes() -> Value {
    json!({ "workflow": null, "steps": {}, "sticky": [] })
}

pub async fn insert_workflow(ctx: &Ctx, scope: &Scope, input: NewWorkflow) -> Result<WorkflowRow, Error> {
    let db = db_of(ctx)?;
    refuse_unseen(ctx, scope, input.draft.to_string(), |what, _| what == "Calendar").await?;
    let id = madops_base::ids::new_id();
    let mut revisions = Map::new();
    for item in crate::definition::steps_of(&input.draft).iter().chain(crate::definition::triggers_of(&input.draft).iter()) {
        revisions.insert(item.get("id").and_then(Value::as_str).unwrap_or("").to_owned(), json!(1));
    }
    let inbound = sync_hook_connections(db, &Map::new(), &with_hooks(&input.draft, &Map::new())).await?;
    let sql = format!(
        "INSERT INTO workflows (account_id, sub_account_id, id, name, type, folder_id, draft, step_revisions, bindings, notes, inbound, draft_by)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) RETURNING {COLUMNS}"
    );
    let rows = db
        .query(
            &sql,
            &[
                Param::from(scope.account_id.clone()),
                Param::from(scope.sub_account_id.clone()),
                Param::from(id),
                Param::from(input.name),
                Param::from(input.type_),
                Param::from(input.folder_id),
                Param::json(&input.draft),
                Param::json(&Value::Object(revisions)),
                Param::json(&Value::Array(input.bindings)),
                Param::json(&input.notes.unwrap_or_else(empty_notes)),
                Param::json(&Value::Object(inbound)),
                Param::json(&Value::Array(edited(&[], &ctx.tenant.principal, ctx.now()))),
            ],
        )
        .await?;
    let row = rows.first().map(WorkflowRow::from_row).ok_or_else(|| Error::other("the workflow was not added"))?;
    log_workflow(ctx, None, &row)?;
    Ok(row)
}

#[derive(Clone, Debug, PartialEq)]
pub struct VersionRow {
    pub account_id: String,
    pub sub_account_id: Option<String>,
    pub workflow_id: String,
    pub number: i64,
    pub definition: Value,
    pub pins: Value,
    pub kind: String,
    pub copied_from: Option<i64>,
    pub published_at: String,
    pub published_by_kind: String,
    pub published_by_id: String,
    pub on_behalf_of: Option<String>,
    pub publisher_role: Value,
    pub contracts: Value,
}

impl VersionRow {
    pub fn runs_as(&self) -> (Option<&str>, &Value) {
        let user = if self.published_by_kind == PrincipalKind::User.as_str() { Some(self.published_by_id.as_str()) } else { self.on_behalf_of.as_deref() };
        (user, &self.publisher_role)
    }

    pub fn from_row(row: &Row) -> Self {
        VersionRow {
            account_id: row.string("account_id"),
            sub_account_id: opt_str(row, "sub_account_id"),
            workflow_id: row.string("workflow_id"),
            number: row.i64("number").unwrap_or(0),
            definition: row.value("definition"),
            pins: row.value("pins"),
            kind: row.string("kind"),
            copied_from: row.i64("copied_from"),
            published_at: row.string("published_at"),
            published_by_kind: row.string("published_by_kind"),
            published_by_id: row.string("published_by_id"),
            on_behalf_of: opt_str(row, "on_behalf_of"),
            publisher_role: row.value("publisher_role"),
            contracts: row.value("contracts"),
        }
    }
}

pub const VERSION_COLUMNS: &str =
    "account_id, sub_account_id, workflow_id, number, definition, pins, kind, copied_from, published_at, published_by_kind, published_by_id, on_behalf_of, publisher_role, contracts";

pub fn version_summary(row: &VersionRow) -> Value {
    json!({
        "number": row.number,
        "publishedAt": row.published_at,
        "publishedBy": { "kind": row.published_by_kind, "id": row.published_by_id },
        "onBehalfOf": row.on_behalf_of,
        "kind": row.kind,
        "copiedFrom": row.copied_from,
    })
}

pub async fn versions_of(db: &Db, account_id: &str, workflow_id: &str) -> Result<Vec<VersionRow>, Error> {
    let sql = format!("SELECT {VERSION_COLUMNS} FROM workflow_versions WHERE account_id = $1 AND workflow_id = $2 ORDER BY number DESC");
    Ok(db.query(&sql, params![account_id, workflow_id]).await?.iter().map(VersionRow::from_row).collect())
}

pub async fn live_versions(db: &Db, account_id: &str, rows: &[&WorkflowRow]) -> Result<HashMap<String, VersionRow>, Error> {
    let live: Vec<(String, String)> = rows.iter().filter_map(|r| Some((r.id.clone(), r.live_version?.to_string()))).collect();
    if live.is_empty() {
        return Ok(HashMap::new());
    }
    let (ids, numbers): (Vec<String>, Vec<String>) = live.into_iter().unzip();
    let sql = format!("SELECT {VERSION_COLUMNS} FROM workflow_versions WHERE account_id = $1 AND (workflow_id, number) IN (SELECT * FROM unnest($2::uuid[], $3::int[]))");
    Ok(db.query(&sql, &[Param::from(account_id), Param::array(&ids), Param::array(&numbers)]).await?.iter().map(VersionRow::from_row).map(|v| (v.workflow_id.clone(), v)).collect())
}

pub async fn version_of(db: &Db, account_id: &str, workflow_id: &str, number: i64) -> Result<Option<VersionRow>, Error> {
    let sql = format!("SELECT {VERSION_COLUMNS} FROM workflow_versions WHERE account_id = $1 AND workflow_id = $2 AND number = $3");
    Ok(db.query(&sql, params![account_id, workflow_id, number.to_string()]).await?.first().map(VersionRow::from_row))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Publisher {
    pub kind: String,
    pub id: String,
    pub on_behalf_of: Option<String>,
    pub role: Value,
}

pub async fn publisher_of(db: &Db, scope: &Scope) -> Result<Publisher, Error> {
    let rows = db.query("SELECT tenancy.principal_kind() AS kind, tenancy.principal_id() AS id, tenancy.on_behalf_of() AS on_behalf_of", &[]).await?;
    let who = rows.first().ok_or_else(|| Error::other("no principal in this transaction"))?;
    let kind = who.string("kind");
    let id = who.string("id");
    let on_behalf_of = opt_str(who, "on_behalf_of");
    let user_id = if kind == "user" { Some(id.clone()) } else { on_behalf_of.clone() };
    let mut role = Value::Null;
    if kind == PrincipalKind::App.as_str() {
        let app = TenantContext::new(&scope.account_id, scope.sub_account_id.clone(), Principal::new(PrincipalKind::App, &id), 1);
        for apps in crate::platform().seams.all::<dyn Source<AppInstall>>() {
            if let Some(found) = apps.find(&app).await? {
                role = json!(found.installer_role);
                break;
            }
        }
    }
    if let Some(user_id) = user_id.filter(|u| !u.is_empty()) {
        let found = db
            .query(
                "SELECT built_in, role_id FROM (
         SELECT 1 AS o, built_in, role_id FROM sub_account_user_roles WHERE sub_account_id = $1 AND account_id = $2 AND user_id = $3
         UNION ALL SELECT 2, built_in, role_id FROM account_user_roles WHERE account_id = $2 AND user_id = $3) r ORDER BY o LIMIT 1",
                params![scope.sub_account_id.as_deref(), &scope.account_id, user_id],
            )
            .await?;
        if let Some(r) = found.first() {
            role = match opt_str(r, "built_in").filter(|b| !b.is_empty()) {
                Some(built_in) => json!({ "builtIn": built_in }),
                None => json!({ "roleId": r.value("role_id") }),
            };
        }
    }
    Ok(Publisher { on_behalf_of: if kind == "user" { None } else { on_behalf_of }, kind, id, role })
}

#[allow(clippy::too_many_arguments)]
pub async fn add_version(db: &Db, row: &WorkflowRow, definition: &Value, kind: &str, copied_from: Option<i64>, pins: &Value, contracts: &Value, keeps: Option<&VersionRow>) -> Result<VersionRow, Error> {
    let publisher = match keeps {
        Some(keeps) => Publisher { kind: keeps.published_by_kind.clone(), id: keeps.published_by_id.clone(), on_behalf_of: keeps.on_behalf_of.clone(), role: keeps.publisher_role.clone() },
        None => publisher_of(db, &row.scope()).await?,
    };
    let sql = format!(
        "INSERT INTO workflow_versions (account_id, sub_account_id, workflow_id, number, definition, pins, kind, copied_from, published_by_kind, published_by_id, on_behalf_of, publisher_role, contracts)
     SELECT $1, $2, $3, coalesce(max(number), 0) + 1, $4, $5, $6, $7, $8, $9, $10, $11, $12 FROM workflow_versions WHERE account_id = $1 AND workflow_id = $3
     RETURNING {VERSION_COLUMNS}"
    );
    let rows = db
        .query(
            &sql,
            &[
                Param::from(row.account_id.clone()),
                Param::from(row.sub_account_id.clone()),
                Param::from(row.id.clone()),
                Param::json(definition),
                Param::json(pins),
                Param::from(kind.to_owned()),
                Param::from(copied_from.map(|c| c.to_string())),
                Param::from(publisher.kind),
                Param::from(publisher.id),
                Param::from(publisher.on_behalf_of),
                if publisher.role.is_null() { Param::from(None::<String>) } else { Param::json(&publisher.role) },
                Param::json(contracts),
            ],
        )
        .await?;
    rows.first().map(VersionRow::from_row).ok_or_else(|| Error::other("the version was not added"))
}

#[derive(Clone, Debug, PartialEq)]
pub struct FolderRow {
    pub id: String,
    pub name: String,
    pub parent_id: Option<String>,
    pub sub_account_id: Option<String>,
    pub version: i64,
    pub deleted_at: Option<String>,
}

impl FolderRow {
    pub fn from_row(row: &Row) -> Self {
        FolderRow {
            id: row.string("id"),
            name: row.string("name"),
            parent_id: opt_str(row, "parent_id"),
            sub_account_id: opt_str(row, "sub_account_id"),
            version: row.i64("version").unwrap_or(0),
            deleted_at: opt_str(row, "deleted_at"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Folders(pub Vec<FolderRow>);

impl Folders {
    pub fn get(&self, id: &str) -> Option<&FolderRow> {
        self.0.iter().find(|f| f.id == id)
    }

    pub fn values(&self) -> impl Iterator<Item = &FolderRow> {
        self.0.iter()
    }

    pub fn shown_in<'a>(&'a self, id: Option<&'a str>) -> Option<&'a str> {
        let mut at = id;
        for _ in 0..=self.0.len() {
            match at.and_then(|id| self.get(id)) {
                Some(folder) if folder.deleted_at.is_some() => at = folder.parent_id.as_deref(),
                _ => return at,
            }
        }
        None
    }
}

pub async fn folders_of(db: &Db, scope: &Scope) -> Result<Folders, Error> {
    let rows = db
        .query(
            "SELECT id, name, parent_id, sub_account_id, version, deleted_at FROM workflow_folders WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2",
            params![&scope.account_id, scope.sub_account_id.as_deref()],
        )
        .await?;
    Ok(Folders(rows.iter().map(FolderRow::from_row).collect()))
}

pub fn path_of(folders: &Folders, id: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut at = folders.shown_in(id).map(str::to_owned);
    while let Some(current) = at.filter(|a| !a.is_empty() && !seen.contains(a)) {
        seen.push(current.clone());
        let Some(folder) = folders.get(&current) else { break };
        out.insert(0, folder.name.clone());
        at = folders.shown_in(folder.parent_id.as_deref()).map(str::to_owned);
    }
    out
}

pub async fn sent_type(db: &Db, row: &WorkflowRow) -> Result<Option<String>, Error> {
    let running = "SELECT definition -> 'builder' ->> 'type' AS type FROM engine.workflow_version WHERE account_id = $1 AND workflow_id = $2 AND retired_at IS NULL";
    if let Some(running) = db.query(running, params![&row.account_id, &row.id]).await?.first() {
        return Ok(running.str("type"));
    }
    let sql = "SELECT v.kind, v.copied_from, e.definition -> 'builder' ->> 'type' AS type
           FROM workflow_versions v LEFT JOIN engine.workflow_version e ON e.account_id = v.account_id AND e.workflow_id = v.workflow_id AND e.published_at = v.published_at
          WHERE v.account_id = $1 AND v.workflow_id = $2 AND v.number = $3
          ORDER BY e.version DESC NULLS LAST LIMIT 1";
    let mut at = row.live_version;
    while let Some(number) = at {
        let rows = db.query(sql, params![&row.account_id, &row.id, number.to_string()]).await?;
        let Some(found) = rows.first() else { break };
        if let Some(type_) = found.str("type") {
            return Ok(Some(type_));
        }
        at = found.i64("copied_from").filter(|_| found.str("kind").as_deref() == Some("undo"));
    }
    Ok(None)
}

#[derive(Default)]
pub struct Shown<'a> {
    pub folders: Option<&'a Folders>,
    pub may_edit: bool,
    pub hook_base: Option<&'a str>,
}

pub async fn to_workflow(db: &Db, row: &WorkflowRow, shown: Shown<'_>) -> Result<Value, Error> {
    let scope = row.scope();
    let owned;
    let folders = match shown.folders {
        Some(folders) => folders,
        None => {
            owned = folders_of(db, &scope).await?;
            &owned
        }
    };
    let versions = versions_of(db, &row.account_id, &row.id).await?;
    let live = row.live_version.and_then(|n| versions.iter().find(|v| v.number == n));
    let draft = parse_definition_value(&row.draft)?;
    let counts = counts_of(db, &row.account_id, std::slice::from_ref(&row.id)).await?.remove(&row.id).unwrap_or_default();
    let published_type = sent_type(db, row).await?;
    let has_draft_changes = match live {
        None => true,
        Some(live) => !same_work(&draft, &parse_definition_value(&live.definition)?) || published_type.as_ref().is_some_and(|sent| *sent != row.type_),
    };
    let hooks: Vec<Value> = triggers_of(&draft)
        .iter()
        .filter(|t| t.get("kind").and_then(Value::as_str) == Some("inbound-webhook"))
        .map(|t| {
            let id = t.get("id").and_then(Value::as_str).unwrap_or("");
            let hook = row.inbound.get(id);
            let token = hook.and_then(|h| h.get("token")).and_then(Value::as_str).filter(|t| !t.is_empty());
            let fields = hook.map(|h| crate::js::strings(h.get("fields"))).unwrap_or_default();
            let url = match token {
                Some(token) if shown.may_edit => json!(format!("{}/hooks/workflows/{token}", shown.hook_base.unwrap_or(""))),
                _ => Value::Null,
            };
            json!({ "triggerId": id, "url": url, "fields": fields })
        })
        .collect();
    let bindings: Vec<Value> = live_bindings(&draft, &row.bindings).iter().map(public_binding).collect();
    Ok(json!({
        "id": row.id,
        "name": row.name,
        "type": row.type_,
        "subAccountId": row.sub_account_id,
        "folderId": folders.shown_in(row.folder_id.as_deref()),
        "folderPath": path_of(folders, row.folder_id.as_deref()),
        "status": row.status,
        "liveVersion": row.live_version,
        "hasDraftChanges": has_draft_changes,
        "publishedType": published_type,
        "revision": row.revision,
        "draft": draft,
        "bindings": bindings,
        "notes": row.notes,
        "lastPublished": live.map(version_summary),
        "inboundWebhooks": hooks,
        "shared": row.shared,
        "counts": { "active": counts.0, "finished": counts.1 },
        "createdAt": row.created_at,
        "deletedAt": row.deleted_at,
        "agentTool": live.and_then(|live| crate::agent_tool::offered(&live.definition)),
    }))
}

#[derive(Clone, Debug, PartialEq)]
pub struct LastChange {
    pub at: String,
    pub by_kind: String,
    pub by_id: String,
    pub on_behalf_of: Option<String>,
}

pub async fn last_changes(db: &Db, scope: &Scope, ids: &[String]) -> Result<HashMap<String, LastChange>, Error> {
    let mut out = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let rows = db
        .query(
            "SELECT DISTINCT ON (l.record_id) l.record_id, e.at, e.principal_kind, e.principal_id, e.on_behalf_of
       FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
      WHERE l.account_id = $1 AND l.sub_account_id IS NOT DISTINCT FROM $2 AND l.record_kind = $3 AND l.record_id = ANY ($4::uuid[])
      ORDER BY l.record_id, e.at DESC, e.id DESC",
            &[Param::from(scope.account_id.clone()), Param::from(scope.sub_account_id.clone()), Param::from(WORKFLOW_KIND), Param::array(ids)],
        )
        .await?;
    for r in rows {
        out.insert(r.string("record_id"), LastChange { at: r.string("at"), by_kind: r.string("principal_kind"), by_id: r.string("principal_id"), on_behalf_of: opt_str(&r, "on_behalf_of") });
    }
    Ok(out)
}

pub async fn counts_of(db: &Db, account_id: &str, workflow_ids: &[String]) -> Result<HashMap<String, (i64, i64)>, Error> {
    let rows = db
        .query(
            "SELECT workflow_id, count(*) FILTER (WHERE status = 'active') AS active, count(*) FILTER (WHERE status <> 'active') AS finished
       FROM workflow_enrollments WHERE account_id = $1 AND workflow_id = ANY ($2::uuid[]) AND NOT test AND deleted_at IS NULL GROUP BY workflow_id",
            &[Param::from(account_id), Param::array(workflow_ids)],
        )
        .await?;
    Ok(rows.iter().map(|r| (r.string("workflow_id"), (r.i64("active").unwrap_or(0), r.i64("finished").unwrap_or(0)))).collect())
}

fn is_state(value: &Value) -> bool {
    value.is_object() && value.get("draft").is_some() && value.get("status").is_some()
}

pub fn place_sub(place: &Place) -> Option<String> {
    (!place.sub_account_id.is_empty()).then(|| place.sub_account_id.clone())
}

async fn standing_version(ctx: &Ctx, db: &Db, row: &WorkflowRow, number: i64) -> Result<Option<(i64, Option<String>)>, Error> {
    let rows = db
        .query(
            "SELECT e.version, e.publisher_role -> 'grant' ->> 'kind' AS kind, e.publisher_role -> 'grant' ->> 'id' AS id, e.publisher_user_id, e.definition -> 'builder' ->> 'type' AS type
           FROM workflow_versions v JOIN engine.workflow_version e ON e.account_id = v.account_id AND e.workflow_id = v.workflow_id AND e.published_at = v.published_at
          WHERE v.account_id = $1 AND v.workflow_id = $2 AND v.number = $3 AND e.grant_revoked_at IS NULL
          ORDER BY e.version DESC LIMIT 1",
            params![&row.account_id, &row.id, number.to_string()],
        )
        .await?;
    let Some(found) = rows.first() else { return Ok(None) };
    let standing = found.i64("version").map(|version| (version, found.str("type")));
    if let Some(kind) = found.str("kind").as_deref().and_then(PrincipalKind::parse) {
        let publisher = Principal { on_behalf_of: found.str("publisher_user_id"), ..Principal::new(kind, found.string("id")) };
        for tool in ["workflows.publish", "workflows.rollback", "workflows.ab-tests.end"] {
            let asked = CheckFor { tool: Some(tool.to_owned()), principal: Some(publisher.clone()), sub_account_id: Some(row.sub_account_id.clone()), ..CheckFor::default() };
            if !matches!(ctx.services.check_for(asked).await?, CheckedFor::Refused { approval_required: false, .. }) {
                return Ok(standing);
            }
        }
        return Ok(None);
    }
    Ok(standing)
}

async fn still_live(db: &Db, row: &WorkflowRow, number: i64) -> Result<bool, Error> {
    let mut at = row.live_version;
    while let Some(live) = at.filter(|live| *live != number) {
        at = version_of(db, &row.account_id, &row.id, live).await?.filter(|v| v.kind == "undo").and_then(|v| v.copied_from);
    }
    Ok(at.is_some())
}

pub struct WorkflowUndo;

#[async_trait]
impl RecordUndoTarget for WorkflowUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("workflows".to_owned(), RoleAction::Edit))
    }

    fn includes(&self) -> Vec<String> {
        vec![ACCOUNT_PLAN_LIMIT.to_owned()]
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let stopped: Vec<String> = items
            .iter()
            .filter(|i| match i.was.as_ref() {
                None | Some(Value::Null) => true,
                Some(was) => {
                    let deleted = was.get("deletedAt").is_some_and(|d| !d.is_null());
                    let live = was.get("liveVersion").is_none_or(Value::is_null);
                    let status = was.get("status").and_then(Value::as_str);
                    deleted || live || (status != Some("published") && status != Some("paused"))
                }
            })
            .map(|i| i.record_id.clone())
            .collect();
        if stopped.is_empty() {
            return Ok(());
        }
        let db = db_of(ctx)?;
        let back = running_count(db, place, Some(&stopped)).await?;
        if back > 0 {
            ctx.services.authorize_change(&["workflows.publish".to_owned()]).await?;
        }
        refuse_undo_past_account_plan(ctx, &place.account_id, place_sub(place).as_deref(), "active-workflows", back, || running_count(db, place, None)).await
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let rows = db
            .query("SELECT version FROM workflows WHERE account_id = $1 AND id = $2 AND sub_account_id IS NOT DISTINCT FROM $3 FOR UPDATE", params![&place.account_id, record_id, place_sub(place)])
            .await?;
        Ok(rows.first().and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let scope = Scope { account_id: place.account_id.clone(), sub_account_id: place_sub(place) };
        let row = find_workflow(db, &scope, record_id, true, true).await?.ok_or_else(|| Error::other(format!("workflow {record_id} is gone")))?;
        if state.is_null() {
            let deleted_at = match &row.deleted_at {
                Some(at) => at.clone(),
                None => madops_base::json::iso_ms(database_now(db).await?),
            };
            let next = write_row(db, &row, Change { deleted_at: Some(Some(deleted_at)), ..Change::default() }, None, true, timed_now()).await?;
            return Ok(Restored { version: next.version, also_changed: None, put: None });
        }
        if !is_state(state) {
            return Err(Error::other("not a workflow line"));
        }
        let draft = parse_definition_value(state.get("draft").unwrap_or(&Value::Null))?;
        if let Some(ctx) = ctx {
            refuse_unseen(ctx, &row.scope(), format!("{} {draft}", row.draft), |_, _| true).await?;
        }
        let mut live_version = row.live_version;
        let mut status = state.get("status").and_then(Value::as_str).unwrap_or("").to_owned();
        let state_live = state.get("liveVersion").and_then(Value::as_i64);
        let deleted_at = state.get("deletedAt").and_then(Value::as_str).map(str::to_owned);
        let stays = match state_live {
            Some(number) => still_live(db, &row, number).await?,
            None => false,
        };
        let comes_back = runs(&status, state_live, deleted_at.as_deref()) && (!row_runs(&row) || !stays);
        let puts_back = match (state_live, ctx) {
            (Some(number), Some(ctx)) if comes_back => standing_version(ctx, db, &row, number).await?,
            _ => None,
        };
        let ended = comes_back && puts_back.is_none();
        if let (Some(_), Some(ctx)) = (&puts_back, ctx) {
            ctx.services.authorize_change(&["workflows.publish".to_owned()]).await?;
        }
        if let (Some(number), Some(ctx)) = (state_live.filter(|_| !ended && (comes_back || !stays)), ctx)
            && let Some(old) = version_of(db, &row.account_id, &row.id, number).await?
        {
            refuse_unseen(ctx, &row.scope(), old.definition.to_string(), |_, _| true).await?;
        }
        let (puts_back, sent_as) = puts_back.unzip();
        match state.get("liveVersion") {
            None | Some(Value::Null) => live_version = None,
            Some(_) if ended => live_version = None,
            Some(_) if !stays => {
                if let Some(old) = match state_live {
                    Some(number) => version_of(db, &row.account_id, &row.id, number).await?,
                    None => None,
                } {
                    let definition = parse_definition_value(&old.definition)?;
                    let contracts = serde_json::to_value(recorded_contracts(&old.contracts, &definition)).unwrap_or(Value::Null);
                    live_version = Some(add_version(db, &row, &definition, "undo", Some(old.number), &old.pins, &contracts, Some(&old)).await?.number);
                }
            }
            Some(_) => {}
        }
        if live_version.is_none() && status != "draft" {
            status = "draft".to_owned();
        }
        let text_of = |key: &str| state.get(key).and_then(Value::as_str).map(str::to_owned);
        let type_ = sent_as.flatten().or_else(|| text_of("type"));
        let put_otherwise = ended || type_ != text_of("type");
        let change = Change {
            name: text_of("name"),
            type_,
            folder_id: Some(text_of("folderId")),
            status: Some(status),
            live_version: Some(live_version),
            draft: Some(draft),
            bindings: state.get("bindings").and_then(Value::as_array).cloned(),
            notes: state.get("notes").cloned(),
            deleted_at: Some(deleted_at),
            puts_back,
            ..Change::default()
        };
        let next = write_row(db, &row, change, None, true, timed_now()).await?;
        let put = if put_otherwise { Some(Put { before: state_of(&row)?.as_object().cloned(), after: state_of(&next)?.as_object().cloned() }) } else { None };
        Ok(Restored { version: next.version, also_changed: None, put })
    }

    async fn describe(&self, db: &Db, place: &Place, record_id: &str, _visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        let scope = Scope { account_id: place.account_id.clone(), sub_account_id: place_sub(place) };
        let row = find_workflow(db, &scope, record_id, false, true).await?;
        Ok(Some(row.map(|r| format!("it is now \"{}\", {}", r.name, r.status)).unwrap_or_default()))
    }
}

async fn running_count(db: &Db, place: &Place, ids: Option<&[String]>) -> Result<i64, Error> {
    let rows = db
        .query(
            "SELECT count(*)::int AS n FROM workflows
          WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND deleted_at IS NULL AND live_version IS NOT NULL AND status IN ('published', 'paused')
            AND ($3::uuid[] IS NULL OR id = ANY ($3::uuid[]))",
            &[Param::from(place.account_id.clone()), Param::from(place_sub(place)), ids.map_or(Param::from(None::<String>), Param::array)],
        )
        .await?;
    Ok(rows.first().and_then(|r| r.i64("n")).unwrap_or(0))
}

pub fn kind_name(kind: PrincipalKind) -> &'static str {
    kind.as_str()
}
