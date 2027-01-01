// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use madops_base_core::context::{Activity, CallResult, Caller, ChangeLine, Ctx, NestedCallOptions, Place, ToolCaller};
use madops_base_core::error::{Error, ErrorCode, ToolError};
use madops_base_core::json::{JsonObject, canonical_json, same_value};
use madops_base_core::tenant::{PrincipalKind, acting_user_of};
use madops_base_core::tool::{ActionClass, Tool, ToolScope};
use serde_json::{Value, json};

use crate::overlay::Overlay;

pub const LINKED_COPY_CHECK: &str = "shared-items.copies.get";
pub const COPY_DRIFT: &str = "shared-items.copies.drift";
pub const COPY_OVERRIDE: &str = "shared-items.override";
pub const PLACING_TOOLS: [&str; 6] = ["shared-items.link", "shared-items.publish", "shared-items.push", "shared-items.pushes.step", "shared-items.follow", "shared-items.pushes.rollback"];
pub const COPIES_LIST: &str = "shared-items.copies.list";
pub const COPIES_LIST_MOST: usize = 500;

const LOCKED_COPY_NEXT: &str = "Change the Shared item at Account level and push it, or unlock it with shared-items.lock; or ask the Account's staff to.";

fn is_uuid_any_case(text: &str) -> bool {
    madops_base_core::ids::is_uuid(&text.to_ascii_lowercase())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedChange {
    pub record_kind: String,
    pub record_id: String,
    pub fields: Vec<String>,
}

impl LinkedChange {
    fn to_json(&self) -> Value {
        json!({ "recordKind": self.record_kind, "recordId": self.record_id, "fields": self.fields })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedCopy {
    pub linked: bool,
    pub locked: bool,
    pub following: bool,
    pub item_id: Option<String>,
    pub may_edit: bool,
    pub reason: Option<String>,
}

const NOT_LINKED: LinkedCopy = LinkedCopy { linked: false, locked: false, following: false, item_id: None, may_edit: true, reason: None };

fn non_empty(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

pub async fn linked_copy(ctx: &Ctx, object_id: &str) -> Result<LinkedCopy, Error> {
    if ctx.tenant.sub_account_id.is_none() {
        return Ok(NOT_LINKED);
    }
    let Some(answer) = ctx.tools().call(LINKED_COPY_CHECK, json!({ "objectId": object_id })).await?.answered()? else { return Ok(NOT_LINKED) };
    let flag = |key: &str| answer.get(key) == Some(&Value::Bool(true));
    Ok(LinkedCopy {
        linked: flag("linked"),
        locked: flag("locked"),
        following: flag("following"),
        may_edit: answer.get("mayEdit") != Some(&Value::Bool(false)),
        item_id: non_empty(answer.get("itemId")),
        reason: non_empty(answer.get("reason")),
    })
}

pub async fn linked_objects(ctx: &Ctx, object_ids: &[String]) -> Result<BTreeSet<String>, Error> {
    let mut out = BTreeSet::new();
    if ctx.tenant.sub_account_id.is_none() {
        return Ok(out);
    }
    let mut ids: Vec<&String> = Vec::new();
    for id in object_ids.iter().filter(|id| is_uuid_any_case(id)) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    for (n, chunk) in ids.chunks(COPIES_LIST_MOST).enumerate() {
        let options = NestedCallOptions { key: Some((n * COPIES_LIST_MOST).to_string()), ..NestedCallOptions::default() };
        let Some(data) = ctx.tools().call_with(COPIES_LIST, json!({ "objectIds": chunk }), options).await?.answered()? else { return Ok(out) };
        for copy in data.get("copies").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
            if let Some(Value::String(id)) = copy.get("objectId") {
                out.insert(id.clone());
            }
        }
    }
    Ok(out)
}

fn refused(error: &ToolError) -> ToolError {
    let mut out = ToolError::new(error.code, error.message.clone());
    out.next.clone_from(&error.next);
    out
}

async fn copy_override(ctx: &Ctx, item_id: &str) -> Result<(), Error> {
    if let CallResult::Err(error) = ctx.tools().call(COPY_OVERRIDE, json!({ "id": item_id })).await? {
        if error.code != ErrorCode::UnknownTool {
            return Err(refused(&error).into());
        }
    }
    Ok(())
}

pub async fn override_copy_edited(ctx: &Ctx, copy: &LinkedCopy) -> Result<(), Error> {
    let Some(item_id) = &copy.item_id else { return Ok(()) };
    if !copy.linked || !copy.following || !persons_edit(ctx) {
        return Ok(());
    }
    copy_override(ctx, item_id).await
}

pub fn persons_edit(ctx: &Ctx) -> bool {
    let principal = &ctx.tenant.principal;
    if ctx.tenant.sub_account_id.is_none() || ctx.through_code.is_some() || ctx.via.iter().any(|tool| PLACING_TOOLS.contains(&tool.as_str())) {
        return false;
    }
    if principal.kind == PrincipalKind::Operator {
        return true;
    }
    acting_user_of(principal).is_some() && principal.kind != PrincipalKind::Routine
}

struct Drift {
    item_id: String,
    changes: Value,
    content: Value,
}

enum Asked<'a> {
    ObjectIds(Vec<String>),
    Changes(&'a [LinkedChange]),
}

async fn drift_of(ctx: &Ctx, asked: Asked<'_>) -> Result<Vec<(String, Drift)>, Error> {
    let input = match &asked {
        Asked::ObjectIds(ids) if ids.is_empty() => return Ok(Vec::new()),
        Asked::Changes(changes) if changes.is_empty() => return Ok(Vec::new()),
        Asked::ObjectIds(ids) => json!({ "objectIds": ids }),
        Asked::Changes(changes) => json!({ "objectIds": changes.iter().map(|c| c.record_id.clone()).collect::<Vec<_>>(), "changes": changes.iter().map(LinkedChange::to_json).collect::<Vec<_>>() }),
    };
    let data = ctx.tools().call(COPY_DRIFT, input).await?.into_result()?;
    let Some(copies) = data.get("copies").and_then(Value::as_array) else { return Err(Error::other("shared-items.copies.drift answered no copies")) };
    let mut out: Vec<(String, Drift)> = Vec::new();
    for copy in copies {
        let object_id = copy.get("objectId").and_then(Value::as_str).unwrap_or_default().to_owned();
        let drift = Drift { item_id: copy.get("itemId").and_then(Value::as_str).unwrap_or_default().to_owned(), changes: copy.get("changes").cloned().unwrap_or(Value::Null), content: copy.get("content").cloned().unwrap_or(Value::Null) };
        match out.iter_mut().find(|(id, _)| *id == object_id) {
            Some(slot) => slot.1 = drift,
            None => out.push((object_id, drift)),
        }
    }
    Ok(out)
}

fn ids_in(input: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Value::Object(fields) = input {
        for value in fields.values() {
            if let Value::String(id) = value {
                if is_uuid_any_case(id) && !out.contains(id) {
                    out.push(id.clone());
                }
            }
        }
    }
    out
}

fn changed_fields(before: Option<&JsonObject>, after: Option<&JsonObject>) -> Vec<String> {
    let (Some(before), Some(after)) = (before, after) else {
        return before.or(after).map(|o| o.keys().cloned().collect()).unwrap_or_default();
    };
    let mut keys: Vec<&String> = before.keys().collect();
    for key in after.keys() {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys.into_iter()
        .filter(|key| canonical_json(before.get(*key).unwrap_or(&Value::Null)) != canonical_json(after.get(*key).unwrap_or(&Value::Null)))
        .cloned()
        .collect()
}

fn changes_of(ctx: &Ctx, lines: &[ChangeLine]) -> Vec<LinkedChange> {
    let Some(here) = &ctx.tenant.sub_account_id else { return Vec::new() };
    let mut changes: Vec<LinkedChange> = Vec::new();
    for line in lines {
        match &line.sub_account {
            Place::Unset => {}
            Place::SubAccount(id) if id == here => {}
            _ => continue,
        }
        let fields = changed_fields(line.before.as_ref(), line.after.as_ref());
        match changes.iter_mut().find(|c| c.record_kind == line.record_kind && c.record_id == line.record_id) {
            Some(seen) => {
                for field in fields {
                    if !seen.fields.contains(&field) {
                        seen.fields.push(field);
                    }
                }
            }
            None => changes.push(LinkedChange { record_kind: line.record_kind.clone(), record_id: line.record_id.clone(), fields }),
        }
    }
    changes
}

async fn refuse_guarded_copies(ctx: &Ctx, list: &[LinkedChange]) -> Result<(), Error> {
    let Some(first) = list.first() else { return Ok(()) };
    let asked = json!({ "objectId": first.record_id, "changes": list.iter().map(LinkedChange::to_json).collect::<Vec<_>>() });
    match ctx.tools().call(LINKED_COPY_CHECK, asked).await? {
        CallResult::Ok { data, .. } => {
            if data.get("mayEdit") == Some(&Value::Bool(false)) {
                let reason = data.get("reason").and_then(Value::as_str).unwrap_or("This is a locked Shared item copy, so it changes only through Shared items.");
                return Err(ToolError::forbidden(reason).with_next(LOCKED_COPY_NEXT).into());
            }
            Ok(())
        }
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => Ok(()),
        CallResult::Err(error) => Err(ToolError::forbidden(format!("This change could not be checked against Shared item copies: {}", error.message)).into()),
    }
}

pub async fn refuse_locked_copies(ctx: &Ctx, lines: &[ChangeLine]) -> Result<(), Error> {
    refuse_guarded_copies(ctx, &changes_of(ctx, lines)).await
}

async fn override_what_the_edit_changed(ctx: &Ctx, changes: &[LinkedChange], before: &[(String, Drift)]) -> Result<(), Error> {
    for (object_id, after) in drift_of(ctx, Asked::Changes(changes)).await? {
        let was = before.iter().find(|(id, _)| *id == object_id).map(|(_, drift)| drift);
        let unchanged = match was {
            None => after.changes.as_array().is_some_and(Vec::is_empty),
            Some(was) => same_value(&was.changes, &after.changes) && was.content == after.content,
        };
        if !unchanged {
            copy_override(ctx, &after.item_id).await?;
        }
    }
    Ok(())
}

struct Tap {
    inner: Caller,
    activity: Activity,
    nested: Arc<Mutex<Vec<(usize, usize)>>>,
}

#[async_trait]
impl ToolCaller for Tap {
    async fn call(&self, name: &str, input: Value, options: NestedCallOptions) -> Result<CallResult, Error> {
        let from = self.activity.held().lines.len();
        let out = self.inner.call_with(name, input, options).await;
        let to = self.activity.held().lines.len();
        if to > from {
            self.nested.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((from, to));
        }
        out
    }
}

pub fn guard_linked_copies(tool: Tool) -> Tool {
    if tool.copy.shared_items != "link" || tool.action_class == ActionClass::Read || tool.scope == ToolScope::Account || tool.name == LINKED_COPY_CHECK {
        return tool;
    }
    let inner = tool.handler.clone();
    let mut includes = tool.includes.clone();
    includes.extend([COPY_DRIFT, COPY_OVERRIDE]);
    Tool {
        includes,
        handler: Arc::new(move |input, ctx| {
            let inner = inner.clone();
            Box::pin(async move {
                let person = persons_edit(&ctx);
                let before = if person { drift_of(&ctx, Asked::ObjectIds(ids_in(&input))).await? } else { Vec::new() };
                let start = ctx.activity.held().lines.len();
                let nested = Arc::new(Mutex::new(Vec::new()));
                let tap = Tap { inner: ctx.tools(), activity: ctx.activity.clone(), nested: nested.clone() };
                let mut wrapped = ctx.clone();
                wrapped.services = Arc::new(Overlay { inner: ctx.services.clone(), reader: None, caller: Some(Caller(Arc::new(tap))) });
                let output = inner(input, wrapped).await?;
                if ctx.tenant.principal.kind == PrincipalKind::System {
                    return Ok(output);
                }
                let lines: Vec<ChangeLine> = {
                    let held = ctx.activity.held();
                    let skipped = nested.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
                    held.lines.iter().enumerate().skip(start).filter(|(at, _)| !skipped.iter().any(|(from, to)| (*from..*to).contains(at))).map(|(_, line)| line.clone()).collect()
                };
                let changes = changes_of(&ctx, &lines);
                refuse_guarded_copies(&ctx, &changes).await?;
                if person {
                    override_what_the_edit_changed(&ctx, &changes, &before).await?;
                }
                Ok(output)
            })
        }),
        ..tool
    }
}

pub fn guarded_tools(tools: Vec<Tool>) -> Vec<Tool> {
    let mut tools = tools;
    if tools.iter().any(|tool| tool.name == LINKED_COPY_CHECK) {
        tools = tools.into_iter().map(guard_linked_copies).collect();
    }
    if tools.iter().any(|tool| tool.name == crate::portal_parts::PORTAL_PARTS_READ) {
        tools = tools.into_iter().map(crate::portal_parts::guard_portal_part).collect();
    }
    tools
}
