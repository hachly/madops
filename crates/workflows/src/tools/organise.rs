// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::collate::locale_compare;
use madops_base::context::{CallResult, ChangeLine, Ctx, NestedCallOptions, Place as LinePlace, kept};
use madops_base::db::{Db, Param, Row, database_now};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, same_value};
use madops_base::js::date_parse;
use madops_base::record::Place;
use madops_base::record::schemas::list_param;
use madops_base::record::state::{RecordUndoTarget, Restored};
use madops_base::record::util::EXAMPLE_ID;
use madops_base::seams::copying::{CopyAsk, copy_allowed_in, copy_target};
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, SensitiveKind, Sensitivity, TakesAway, Tool, ToolScope, handler};
use madops_base::z::{self, js_trim};
use serde_json::{Map, Value, json};

use crate::definition::{bindings_for, rename_steps, start_of, steps_of, triggers_of};
use crate::js::Obj;
use crate::schemas::{FORMAT, folder, id, instant, item_result, key, notes as notes_schema, page_input, problem, sticky_colour, workflow, workflow_status, workflow_summary};
use crate::agent_tool::{TRIGGER, offered};
use crate::store::{Change, FolderRow, Folders, LastChange, NewWorkflow, Scope, VersionRow, WorkflowRow, counts_of, db_of, find_workflow, folders_of, insert_workflow, invalid, last_changes, live_versions, not_found, parse_definition_value, path_of, readable, save_workflow, scope_of, version_summary, workflow_or_404};
use crate::tools::common::{MODULE, workflow_tool};
use crate::publishing::with_checks_answered;
use crate::tools::workflows::{folder_or_404, require_unlocked, show};

pub const FOLDER_KIND: &str = "workflow-folder";
const NOTE_LIMIT: usize = 5_000;

const FOLDER_COLUMNS: &str = "id, name, parent_id, sub_account_id, version, deleted_at";

fn scope_param(scope: &Scope) -> [Param; 2] {
    [Param::from(&scope.account_id), Param::from(scope.sub_account_id.clone())]
}

async fn lock_folder(db: &Db, scope: &Scope, id: &str) -> Result<FolderRow, Error> {
    let [account, sub] = scope_param(scope);
    let rows = db
        .query(&format!("SELECT {FOLDER_COLUMNS} FROM workflow_folders WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND id = $3 AND deleted_at IS NULL FOR UPDATE"), &[account, sub, Param::from(id)])
        .await?;
    match rows.first() {
        Some(row) => Ok(FolderRow::from_row(row)),
        None => Err(not_found().into()),
    }
}

fn folder_state(row: &FolderRow) -> Obj {
    let mut out = Map::new();
    out.insert("name".into(), json!(row.name));
    out.insert("parentId".into(), json!(row.parent_id));
    out.insert("deletedAt".into(), json!(row.deleted_at.as_deref().map(iso_of)));
    out
}

fn iso_of(text: &str) -> String {
    date_parse(text).map(iso_ms).unwrap_or_else(|| text.to_owned())
}

fn log_folder(ctx: &Ctx, before: Option<&FolderRow>, after: &FolderRow) {
    let mut line = ChangeLine::new(FOLDER_KIND, after.id.clone(), before.map(folder_state), Some(folder_state(after)), before.map(|b| b.version), after.version);
    line.sub_account = LinePlace::of(after.sub_account_id.clone());
    ctx.activity.change(line);
}

struct FolderWrite<'a> {
    name: &'a str,
    parent_id: Option<String>,
    deleted_at: Option<String>,
}

async fn write_folder(db: &Db, account_id: &str, sub_account_id: Option<String>, id: &str, next: FolderWrite<'_>) -> Result<FolderRow, Error> {
    let rows = db
        .query(
            &format!(
                "UPDATE workflow_folders SET name = $4, parent_id = $5, deleted_at = $6, version = version + 1
      WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND id = $3 RETURNING {FOLDER_COLUMNS}"
            ),
            &[Param::from(account_id), Param::from(sub_account_id), Param::from(id), Param::from(next.name), Param::from(next.parent_id), Param::from(next.deleted_at)],
        )
        .await?;
    match rows.first() {
        Some(row) => Ok(FolderRow::from_row(row)),
        None => Err(Error::other("the folder went missing while locked")),
    }
}

async fn name_taken(db: &Db, scope: &Scope, parent_id: Option<&str>, name: &str, except: Option<&str>) -> Result<bool, Error> {
    let [account, sub] = scope_param(scope);
    let rows = db
        .query(
            "SELECT 1 FROM workflow_folders WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND parent_id IS NOT DISTINCT FROM $3
        AND lower(name) = lower($4) AND deleted_at IS NULL AND id IS DISTINCT FROM $5",
            &[account, sub, Param::from(parent_id), Param::from(name), Param::from(except)],
        )
        .await?;
    Ok(!rows.is_empty())
}

fn folder_out(folders: &Folders, row: &FolderRow) -> Value {
    let mut with = folders.clone();
    match with.0.iter().position(|f| f.id == row.id) {
        Some(at) => with.0[at] = row.clone(),
        None => with.0.push(row.clone()),
    }
    json!({ "id": row.id, "name": row.name, "parentId": with.shown_in(row.parent_id.as_deref()), "path": path_of(&with, Some(&row.id)) })
}

pub struct FolderUndo;

#[async_trait]
impl RecordUndoTarget for FolderUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("workflows".to_owned(), RoleAction::Edit))
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let rows = db
            .query(
                "SELECT version FROM workflow_folders WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND id = $3 FOR UPDATE",
                &[Param::from(&place.account_id), Param::from(crate::store::place_sub(place)), Param::from(record_id)],
            )
            .await?;
        Ok(rows.first().and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let sub = crate::store::place_sub(place);
        let rows = db
            .query(
                &format!("SELECT {FOLDER_COLUMNS} FROM workflow_folders WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND id = $3"),
                &[Param::from(&place.account_id), Param::from(sub.clone()), Param::from(record_id)],
            )
            .await?;
        let Some(row) = rows.first().map(FolderRow::from_row) else { return Err(Error::other(format!("folder {record_id} is gone"))) };
        let next = if state.is_null() {
            let deleted_at = match &row.deleted_at {
                Some(at) => Some(at.clone()),
                None => Some(iso_ms(database_now(db).await.map_err(Error::from)?)),
            };
            write_folder(db, &place.account_id, sub, record_id, FolderWrite { name: &row.name, parent_id: row.parent_id.clone(), deleted_at }).await?
        } else {
            let name = state.get("name").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| row.name.clone());
            let parent_id = state.get("parentId").and_then(Value::as_str).map(str::to_owned);
            let deleted_at = state.get("deletedAt").and_then(Value::as_str).filter(|d| !d.is_empty()).map(iso_of);
            write_folder(db, &place.account_id, sub, record_id, FolderWrite { name: &name, parent_id, deleted_at }).await?
        };
        Ok(Restored { version: next.version, also_changed: None, put: None })
    }
}

fn summary(folders: &Folders, row: &WorkflowRow, live: Option<&VersionRow>, counts: (i64, i64), change: Option<&LastChange>) -> Result<Value, Error> {
    let triggers: Vec<Value> = readable(parse_definition_value(&row.draft))?.iter().flat_map(triggers_of).map(|t| json!({ "id": t.get("id").cloned().unwrap_or(Value::Null), "kind": t.get("kind").cloned().unwrap_or(Value::Null) })).collect();
    let by = change.map(|c| json!({ "kind": c.by_kind, "id": c.by_id }));
    let updated_at = iso_of(change.map(|c| c.at.as_str()).unwrap_or(&row.created_at));
    Ok(json!({
        "id": row.id,
        "name": row.name,
        "type": row.type_,
        "status": row.status,
        "folderId": folders.shown_in(row.folder_id.as_deref()),
        "folderPath": path_of(folders, row.folder_id.as_deref()),
        "liveVersion": row.live_version,
        "lastPublished": live.map(version_summary),
        "agentTool": live.and_then(|live| offered(&live.definition)),
        "counts": { "active": counts.0, "finished": counts.1 },
        "createdAt": row.created_at,
        "deletedAt": row.deleted_at,
        "triggers": triggers,
        "updatedAt": updated_at,
        "updatedBy": by,
        "deletedBy": if row.deleted_at.is_none() { None } else { by.clone() },
    }))
}

fn str_of<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

async fn folder_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let name = js_trim(str_of(&input, "name").unwrap_or("")).to_owned();
    if name.is_empty() {
        return Err(invalid("name", "A folder needs a name.").into());
    }
    let parent_id = str_of(&input, "parentId").map(str::to_owned);
    if let Some(parent_id) = &parent_id {
        lock_folder(db, &scope, parent_id).await?;
    }
    if name_taken(db, &scope, parent_id.as_deref(), &name, None).await? {
        return Err(invalid("name", format!("The name \"{name}\" is taken in that folder.")).into());
    }
    let [account, sub] = scope_param(&scope);
    let rows = db
        .query(
            &format!("INSERT INTO workflow_folders (account_id, sub_account_id, id, name, parent_id) VALUES ($1, $2, $3, $4, $5) RETURNING {FOLDER_COLUMNS}"),
            &[account, sub, Param::from(new_id()), Param::from(&name), Param::from(parent_id)],
        )
        .await?;
    let row = FolderRow::from_row(rows.first().ok_or_else(|| Error::other("the folder insert returned no row"))?);
    log_folder(&ctx, None, &row);
    Ok(folder_out(&folders_of(db, &scope).await?, &row))
}

async fn folder_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let row = lock_folder(db, &scope, str_of(&input, "id").unwrap_or("")).await?;
    let name = match str_of(&input, "name") {
        None => row.name.clone(),
        Some(name) => js_trim(name).to_owned(),
    };
    if name.is_empty() {
        return Err(invalid("name", "A folder needs a name.").into());
    }
    let mut parent_id = match input.get("parentId") {
        None => folders_of(db, &scope).await?.shown_in(row.parent_id.as_deref()).map(str::to_owned),
        Some(value) => value.as_str().map(str::to_owned),
    };
    if let Some(parent) = &mut parent_id {
        *parent = lock_folder(db, &scope, parent).await?.id;
        let folders = folders_of(db, &scope).await?;
        let mut at = Some(parent.clone());
        let mut seen: HashSet<String> = HashSet::new();
        while let Some(current) = at.clone() {
            if seen.contains(&current) {
                break;
            }
            if current == row.id {
                return Err(invalid("parentId", "A folder cannot go inside itself or a folder inside it.").into());
            }
            seen.insert(current.clone());
            at = folders.get(&current).and_then(|f| f.parent_id.clone());
        }
    }
    if name == row.name && parent_id == row.parent_id {
        return Ok(kept(&ctx, folder_out(&folders_of(db, &scope).await?, &row)));
    }
    if name_taken(db, &scope, parent_id.as_deref(), &name, Some(&row.id)).await? {
        return Err(invalid("name", format!("The name \"{name}\" is taken in that folder.")).into());
    }
    let next = write_folder(db, &scope.account_id, scope.sub_account_id.clone(), &row.id, FolderWrite { name: &name, parent_id, deleted_at: None }).await?;
    log_folder(&ctx, Some(&row), &next);
    Ok(folder_out(&folders_of(db, &scope).await?, &next))
}

async fn folder_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let row = lock_folder(db, &scope, str_of(&input, "id").unwrap_or("")).await?;
    let [account, sub] = scope_param(&scope);
    let inside = db
        .query("SELECT id FROM workflows WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND folder_id = $3 ORDER BY id", &[account, sub, Param::from(&row.id)])
        .await?;
    let mut moved_workflows: Vec<String> = Vec::new();
    for found in inside {
        let id = found.string("id");
        let Some(w) = find_workflow(db, &scope, &id, true, true).await? else { continue };
        save_workflow(&ctx, &w, Change { folder_id: Some(row.parent_id.clone()), ..Change::default() }).await?;
        moved_workflows.push(id);
    }
    let [account, sub] = scope_param(&scope);
    let children: Vec<FolderRow> = db
        .query(
            &format!("SELECT {FOLDER_COLUMNS} FROM workflow_folders WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND parent_id = $3 AND deleted_at IS NULL ORDER BY id FOR UPDATE"),
            &[account, sub, Param::from(&row.id)],
        )
        .await?
        .iter()
        .map(FolderRow::from_row)
        .collect();
    let mut moved_folders: Vec<String> = Vec::new();
    for child in children {
        let mut name = child.name.clone();
        let mut n = 2;
        while name_taken(db, &scope, row.parent_id.as_deref(), &name, Some(&child.id)).await? {
            name = format!("{} ({n})", child.name);
            n += 1;
        }
        let next = write_folder(db, &scope.account_id, scope.sub_account_id.clone(), &child.id, FolderWrite { name: &name, parent_id: row.parent_id.clone(), deleted_at: None }).await?;
        log_folder(&ctx, Some(&child), &next);
        moved_folders.push(child.id.clone());
    }
    let now = iso_ms(database_now(db).await.map_err(Error::from)?);
    let next = write_folder(db, &scope.account_id, scope.sub_account_id.clone(), &row.id, FolderWrite { name: &row.name, parent_id: row.parent_id.clone(), deleted_at: Some(now) }).await?;
    log_folder(&ctx, Some(&row), &next);
    Ok(json!({ "id": row.id, "movedWorkflows": moved_workflows, "movedFolders": moved_folders }))
}

async fn move_workflows(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let folder_id = str_of(&input, "folderId").map(str::to_owned);
    if let Some(folder_id) = &folder_id {
        folder_or_404(db, &scope, folder_id).await?;
    }
    let mut results: Vec<Value> = Vec::new();
    let mut moved = 0;
    let ids: Vec<String> = crate::js::strings(input.get("ids"));
    for id in ids {
        match find_workflow(db, &scope, &id, true, false).await? {
            None => results.push(json!({ "id": id, "ok": false, "error": { "code": "not_found", "message": "Not found." } })),
            Some(row) if row.folder_id == folder_id => results.push(json!({ "id": id, "ok": true, "error": null })),
            Some(row) => {
                save_workflow(&ctx, &row, Change { folder_id: Some(folder_id.clone()), ..Change::default() }).await?;
                moved += 1;
                results.push(json!({ "id": id, "ok": true, "error": null }));
            }
        }
    }
    if results.iter().all(|r| r.get("error").and_then(|e| e.get("code")).and_then(Value::as_str) == Some("not_found")) {
        return Err(not_found().into());
    }
    let out = json!({ "results": results });
    Ok(if moved == 0 { kept(&ctx, out) } else { out })
}

fn group_thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn too_long(path: &str, text: Option<&Value>) -> Result<(), Error> {
    if let Some(Value::String(text)) = text {
        let length = text.encode_utf16().count();
        if length > NOTE_LIMIT {
            return Err(invalid(path, format!("A note is at most 5,000 characters; this one has {}.", group_thousands(length))).into());
        }
    }
    Ok(())
}

async fn notes_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = workflow_or_404(db, &scope_of(&ctx), str_of(&input, "workflowId").unwrap_or(""), true, false).await?;
    too_long("workflow", input.get("workflow"))?;
    let given_steps = input.get("steps").and_then(Value::as_object).cloned().unwrap_or_default();
    for (id, text) in &given_steps {
        too_long(&format!("steps.{id}"), Some(text))?;
    }
    let given_sticky = input.get("sticky").and_then(Value::as_array).cloned();
    for (i, n) in given_sticky.iter().flatten().enumerate() {
        too_long(&format!("sticky.{i}.text"), n.get("text"))?;
    }
    let mut steps = row.notes.get("steps").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut workflow_note = row.notes.get("workflow").cloned().unwrap_or(Value::Null);
    let mut sticky = row.notes.get("sticky").cloned().unwrap_or(Value::Null);
    if let Some(note) = input.get("workflow") {
        workflow_note = note.clone();
    }
    for (id, text) in given_steps {
        if text.is_null() {
            steps.remove(&id);
        } else {
            steps.insert(id, text);
        }
    }
    if let Some(list) = given_sticky {
        sticky = Value::Array(
            list.iter()
                .map(|n| {
                    let mut note = Map::new();
                    note.insert("id".into(), n.get("id").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!(new_id())));
                    note.insert("text".into(), n.get("text").cloned().unwrap_or(Value::Null));
                    note.insert("nearStepId".into(), n.get("nearStepId").cloned().unwrap_or(Value::Null));
                    if let Some(Value::String(colour)) = n.get("color")
                        && !colour.is_empty()
                        && colour != "yellow"
                    {
                        note.insert("color".into(), json!(colour));
                    }
                    Value::Object(note)
                })
                .collect(),
        );
    }
    let next = json!({ "workflow": workflow_note, "steps": steps, "sticky": sticky });
    if same_value(&next, &row.notes) {
        return Ok(kept(&ctx, row.notes.clone()));
    }
    Ok(save_workflow(&ctx, &row, Change { notes: Some(next), ..Change::default() }).await?.notes)
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let folder_id = str_of(&input, "folderId").map(str::to_lowercase);
    if let Some(folder_id) = &folder_id {
        folder_or_404(db, &scope, folder_id).await?;
    }
    let top_level = input.get("topLevel") == Some(&Value::Bool(true));
    if folder_id.is_some() && top_level {
        return Err(invalid("topLevel", "Ask for one folder or for the top level, not both.").into());
    }
    let created_from = str_of(&input, "createdFrom").filter(|s| !s.is_empty()).map(str::to_owned);
    let created_to = str_of(&input, "createdTo").filter(|s| !s.is_empty()).map(str::to_owned);
    if let (Some(from), Some(to)) = (&created_from, &created_to)
        && let (Some(from), Some(to)) = (date_parse(from), date_parse(to))
        && from > to
    {
        return Err(invalid("createdFrom", "The date filter starts after it ends: \"createdFrom\" is later than \"createdTo\".").into());
    }
    let after = str_of(&input, "cursor").map(str::to_owned);
    if let Some(after) = &after {
        let valid = id().parse(&json!(after)).is_ok() && {
            let [account, sub] = scope_param(&scope);
            !db.query("SELECT 1 FROM workflows WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND id = $3", &[account, sub, Param::from(after)]).await?.is_empty()
        };
        if !valid {
            return Err(invalid("cursor", "This cursor is not valid; ask for the first page again.").into());
        }
    }
    let [account, sub] = scope_param(&scope);
    let rows: Vec<Row> = db
        .query(
            "SELECT account_id, sub_account_id, id, name, type, folder_id, status, live_version, revision, draft, step_revisions, bindings, notes, inbound, shared, version, created_at, deleted_at,
                ($7::uuid IS NULL OR (created_at, id) < (SELECT c.created_at, c.id FROM workflows c WHERE c.account_id = $1 AND c.id = $7)) AS after_cursor
           FROM workflows WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND (deleted_at IS NOT NULL) = $3
            AND ($4::text IS NULL OR strpos(lower(name), lower($4)) > 0)
            AND ($5::timestamptz IS NULL OR created_at >= $5) AND ($6::timestamptz IS NULL OR created_at <= $6)
          ORDER BY created_at DESC, id DESC",
            &[
                account,
                sub,
                Param::from(input.get("trash") == Some(&Value::Bool(true))),
                Param::from(str_of(&input, "q").map(str::to_owned)),
                Param::from(str_of(&input, "createdFrom").map(str::to_owned)),
                Param::from(str_of(&input, "createdTo").map(str::to_owned)),
                Param::from(after.clone()),
            ],
        )
        .await?;
    let statuses: Option<Vec<String>> = input.get("status").filter(|s| !s.is_null()).map(|s| crate::js::strings(Some(s)));
    let trigger_kind = str_of(&input, "triggerKind").filter(|s| !s.is_empty());
    let step_kinds: Option<Vec<String>> = input.get("stepKind").filter(|s| !s.is_null()).map(|s| crate::js::strings(Some(s)));
    let template_id = str_of(&input, "templateId").filter(|s| !s.is_empty());
    let folders = folders_of(db, &scope).await?;
    let mut matching: Vec<(WorkflowRow, bool)> = Vec::new();
    let all: Vec<WorkflowRow> = rows.iter().map(WorkflowRow::from_row).collect();
    let running: Vec<&WorkflowRow> = all.iter().filter(|row| trigger_kind == Some(TRIGGER) && ["published", "paused"].contains(&row.status.as_str())).collect();
    let mut tools = live_versions(db, &scope.account_id, &running).await?;
    tools.retain(|_, live| offered(&live.definition).is_some());
    for (r, row) in rows.iter().zip(all) {
        if (top_level || folder_id.is_some()) && folders.shown_in(row.folder_id.as_deref()) != folder_id.as_deref() {
            continue;
        }
        if let Some(statuses) = &statuses
            && !statuses.contains(&row.status)
        {
            continue;
        }
        let draft = readable(parse_definition_value(&row.draft))?.unwrap_or_default();
        if let Some(kind) = trigger_kind
            && !tools.contains_key(&row.id)
            && !triggers_of(&draft).iter().any(|t| t.get("kind").and_then(Value::as_str) == Some(kind))
        {
            continue;
        }
        if let Some(kinds) = &step_kinds
            && !kinds.is_empty()
            && !steps_of(&draft).iter().any(|s| s.get("kind").and_then(Value::as_str).is_some_and(|k| kinds.iter().any(|x| x == k)))
        {
            continue;
        }
        if let Some(template) = template_id
            && !steps_of(&draft).iter().any(|s| {
                matches!(s.get("kind").and_then(Value::as_str), Some("send" | "interactive"))
                    && ["emailTemplateId", "templateId", "fallbackTemplateId"].iter().any(|key| s.get(*key).and_then(Value::as_str) == Some(template))
            })
        {
            continue;
        }
        matching.push((row, r.bool("after_cursor").unwrap_or(false)));
    }
    let mut changes: Option<HashMap<String, LastChange>> = None;
    if let Some(user) = str_of(&input, "updatedBy") {
        let ids: Vec<String> = matching.iter().map(|(r, _)| r.id.clone()).collect();
        let found = last_changes(db, &scope, &ids).await?;
        matching.retain(|(row, _)| found.get(&row.id).is_some_and(|c| (c.by_kind == "user" && c.by_id == user) || c.on_behalf_of.as_deref() == Some(user)));
        changes = Some(found);
    }
    let limit = input.get("limit").and_then(Value::as_f64).unwrap_or(50.0);
    let size = limit.max(1.0).min(200.0) as usize;
    let rest: Vec<&WorkflowRow> = matching.iter().filter(|(_, after)| *after).map(|(r, _)| r).collect();
    let page: Vec<&WorkflowRow> = rest.iter().take(size).copied().collect();
    let cursor = if rest.len() > size { page.last().map(|r| r.id.clone()) } else { None };
    let changes = match changes {
        Some(changes) => changes,
        None => last_changes(db, &scope, &page.iter().map(|r| r.id.clone()).collect::<Vec<_>>()).await?,
    };
    let versions = live_versions(db, &scope.account_id, &page).await?;
    let counts = counts_of(db, &scope.account_id, &page.iter().map(|r| r.id.clone()).collect::<Vec<_>>()).await?;
    let mut workflows: Vec<Value> = Vec::new();
    for row in &page {
        workflows.push(summary(&folders, row, versions.get(&row.id), counts.get(&row.id).copied().unwrap_or_default(), changes.get(&row.id))?);
    }
    let mut live: Vec<&FolderRow> = folders.values().filter(|f| f.deleted_at.is_none()).collect();
    live.sort_by(|a, b| locale_compare(&a.name, &b.name));
    Ok(json!({
        "workflows": workflows,
        "cursor": cursor,
        "count": matching.len(),
        "folders": live.iter().map(|f| folder_out(&folders, f)).collect::<Vec<_>>(),
    }))
}

async fn bulk(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if str_of(&input, "action") != Some("publish") {
        return each(&input, &ctx).await;
    }
    let mut drafts = Vec::new();
    for id in crate::js::strings(input.get("ids")) {
        drafts.extend(find_workflow(db_of(&ctx)?, &scope_of(&ctx), &id, false, false).await?.map(|row| (row.draft, None)));
    }
    with_checks_answered(&ctx, &drafts, each(&input, &ctx)).await
}

async fn each(input: &Value, ctx: &Ctx) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let scope = scope_of(ctx);
    let action = str_of(input, "action").unwrap_or("").to_owned();
    let folder_given = input.get("folderId");
    if action == "move" {
        let Some(folder) = folder_given else { return Err(invalid("folderId", "Moving needs a folder, or null for the top level.").into()) };
        if let Some(folder_id) = folder.as_str() {
            folder_or_404(db, &scope, folder_id).await?;
        }
    }
    let mut results: Vec<Value> = Vec::new();
    let mut done = 0;
    for id in crate::js::strings(input.get("ids")) {
        if action == "draft"
            && let Some(row) = find_workflow(db, &scope, &id, false, false).await?
            && (row.status == "draft" || row.status == "unpublished")
        {
            results.push(json!({ "id": id, "ok": true, "error": null, "problems": [] }));
            continue;
        }
        let (tool, args) = match action.as_str() {
            "move" => ("workflows.move", json!({ "ids": [id], "folderId": folder_given.cloned().unwrap_or(Value::Null) })),
            "pause" => ("workflows.pause", json!({ "id": id })),
            "publish" => ("workflows.publish", json!({ "id": id })),
            "draft" => ("workflows.unpublish", json!({ "id": id, "stop": input.get("stop") == Some(&Value::Bool(true)) })),
            _ => ("workflows.delete", json!({ "id": id, "confirm": false })),
        };
        let out = ctx.tools().call_with(tool, args, NestedCallOptions { key: Some(id.clone()), ..NestedCallOptions::default() }).await?;
        let error = match out {
            CallResult::Ok { .. } => {
                results.push(json!({ "id": id, "ok": true, "error": null, "problems": [] }));
                done += 1;
                continue;
            }
            CallResult::Err(error) => error,
        };
        if error.code == ErrorCode::ApprovalRequired {
            return Err(Error::Tool(error));
        }
        let checked = if action == "publish" && error.code == ErrorCode::InvalidInput { Some(ctx.tools().call("workflows.validate", json!({ "id": id })).await?) } else { None };
        let problems = checked.as_ref().and_then(|checked| checked.data()).map_or_else(|| json!([]), |data| data["problems"].clone());
        results.push(json!({ "id": id, "ok": false, "error": { "code": error.code.as_str(), "message": error.message }, "problems": problems }));
    }
    if done == 0 && action == "draft" && results.iter().all(|r| r.get("ok") == Some(&Value::Bool(true))) {
        return Ok(kept(ctx, json!({ "results": results })));
    }
    if done == 0 {
        let said: Vec<String> = results.iter().map(|r| r.get("error").and_then(|e| e.get("message")).and_then(Value::as_str).unwrap_or("").to_owned()).collect();
        return Err(ToolError::new(ErrorCode::InvalidInput, format!("No workflow changed: {}", said.join(" "))).with_fields(vec![FieldProblem::new("ids", "No workflow changed.")]).into());
    }
    Ok(json!({ "results": results }))
}

async fn source_of(db: &Db, scope: &Scope, id: &str) -> Result<WorkflowRow, Error> {
    if let Some(own) = find_workflow(db, scope, id, false, true).await? {
        return Ok(own);
    }
    if scope.sub_account_id.is_none() {
        let rows = db.query("SELECT sub_account_id FROM workflows WHERE account_id = $1 AND id = $2", &[Param::from(&scope.account_id), Param::from(id)]).await?;
        if let Some(found) = rows.first() {
            let there = Scope { account_id: scope.account_id.clone(), sub_account_id: crate::store::opt_str(found, "sub_account_id") };
            if let Some(row) = find_workflow(db, &there, id, false, true).await? {
                return Ok(row);
            }
        }
    }
    Err(not_found().into())
}

async fn copy(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let source = source_of(db, &scope, str_of(&input, "id").unwrap_or("")).await?;
    if let Some(sub) = &source.sub_account_id {
        copy_allowed_in(&ctx, "workflows.get", sub).await?;
    }
    let target_sub = copy_target(&ctx, CopyAsk { to: str_of(&input, "toSubAccountId"), from: source.sub_account_id.as_deref(), path: "toSubAccountId", as_tool: Some("workflows.copy") }).await?;
    let target = Scope { account_id: scope.account_id.clone(), sub_account_id: target_sub };
    if source.deleted_at.is_some() {
        return Err(invalid("id", "This workflow is in the trash; restore it before copying it.").into());
    }
    let draft = parse_definition_value(&source.draft)?;
    let moved = target.sub_account_id != source.sub_account_id;
    let bindings = if moved { bindings_for(&draft) } else { source.bindings.clone() };
    let name = str_of(&input, "name").map(|n| js_trim(n).to_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("{} (copy)", source.name));
    let row = insert_workflow(
        &ctx,
        &target,
        NewWorkflow { name, type_: source.type_.clone(), folder_id: if moved { None } else { source.folder_id.clone() }, draft, bindings, notes: Some(source.notes.clone()) },
    )
    .await?;
    let Some(there) = target.sub_account_id.filter(|sub| scope.sub_account_id.as_ref() != Some(sub)) else { return show(&ctx, &row).await };
    let options = NestedCallOptions { sub_account_id: Some(there), ..NestedCallOptions::default() };
    Ok(ctx.tools().call_with("workflows.get", json!({ "id": row.id }), options).await?.into_result()?)
}

fn utf16_prefix(text: &str, units: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        used += c.len_utf16();
        if used > units {
            break;
        }
        out.push(c);
    }
    out
}

fn linear(step: &Value) -> bool {
    !step.get("branches").is_some_and(Value::is_array) && step.get("kind").and_then(Value::as_str) != Some("goto")
}

async fn steps_copy(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let from = workflow_or_404(db, &scope, str_of(&input, "fromId").unwrap_or(""), false, false).await?;
    let to = workflow_or_404(db, &scope, str_of(&input, "toId").unwrap_or(""), true, false).await?;
    require_unlocked(&to)?;
    let source = parse_definition_value(&from.draft)?;
    let source_steps = steps_of(&source);
    let mut picked: Vec<Value> = Vec::new();
    for (n, id) in crate::js::strings(input.get("stepIds")).iter().enumerate() {
        let Some(step) = source_steps.iter().find(|s| s.get("id").and_then(Value::as_str) == Some(id.as_str())) else {
            return Err(invalid(format!("stepIds.{n}"), format!("{} has no step {id}.", from.name)).into());
        };
        picked.push(step.clone());
    }
    let draft = parse_definition_value(&to.draft)?;
    let draft_steps = steps_of(&draft);
    let draft_triggers = triggers_of(&draft);
    let mut copies = {
        let taken: RefCell<HashSet<String>> = RefCell::new(draft_steps.iter().chain(draft_triggers.iter()).filter_map(|s| s.get("id").and_then(Value::as_str).map(str::to_owned)).collect());
        let fresh = |old: &str| -> String {
            let head = utf16_prefix(old, 50);
            let mut id = format!("{head}-c");
            let mut n = 2;
            while taken.borrow().contains(&id) {
                id = format!("{head}-c{n}");
                n += 1;
            }
            taken.borrow_mut().insert(id.clone());
            id
        };
        rename_steps(&picked, &fresh)
    };
    let after_step_id = str_of(&input, "afterStepId");
    let after_at = after_step_id.and_then(|a| draft_steps.iter().position(|s| s.get("id").and_then(Value::as_str) == Some(a)));
    if let Some(a) = after_step_id
        && after_at.is_none()
    {
        return Err(invalid("afterStepId", format!("{} has no step {a}.", to.name)).into());
    }
    let after = after_at.map(|i| &draft_steps[i]);
    let rest: Option<String> = match after {
        Some(after) => after.get("next").and_then(Value::as_str).map(str::to_owned),
        None => start_of(&draft),
    };
    let ids: Vec<Value> = copies.iter().map(|c| c.get("id").cloned().unwrap_or(Value::Null)).collect();
    for (i, copy) in copies.iter_mut().enumerate() {
        if linear(copy)
            && let Some(fields) = copy.as_object_mut()
        {
            let next = ids.get(i + 1).cloned().unwrap_or_else(|| rest.clone().map(Value::String).unwrap_or(Value::Null));
            fields.insert("next".into(), next);
        }
    }
    let mut steps = draft_steps.clone();
    let at = after_at.map(|i| i + 1).unwrap_or(0);
    if let Some(after) = after
        && linear(after)
        && let Some(fields) = steps[at - 1].as_object_mut()
    {
        fields.insert("next".into(), ids.first().cloned().unwrap_or(Value::Null));
    }
    let first_id = ids.first().cloned();
    steps.splice(at..at, copies.iter().cloned());
    let triggers: Vec<Value> = match (&after, &first_id) {
        (None, Some(first)) => draft_triggers
            .iter()
            .map(|t| {
                let starts_at_rest = match t.get("start") {
                    Some(Value::Null) => rest.is_none(),
                    Some(Value::String(start)) => rest.as_deref() == Some(start.as_str()),
                    _ => false,
                };
                if starts_at_rest {
                    let mut t = t.clone();
                    if let Some(fields) = t.as_object_mut() {
                        fields.insert("start".into(), first.clone());
                    }
                    t
                } else {
                    t.clone()
                }
            })
            .collect(),
        _ => draft_triggers.clone(),
    };
    let mut whole = draft.as_object().cloned().unwrap_or_default();
    whole.insert("format".into(), json!(FORMAT));
    whole.insert("steps".into(), Value::Array(steps));
    whole.insert("triggers".into(), Value::Array(triggers));
    let next = parse_definition_value(&Value::Object(whole))?;
    let saved = save_workflow(&ctx, &to, Change { draft: Some(next), ..Change::default() }).await?;
    show(&ctx, &saved).await
}

pub fn tools() -> Vec<Tool> {
    let folder_create_tool = workflow_tool(Tool {
        name: "workflows.folders.create",
        title: "Add a workflow folder",
        description: "Adds a folder, at the top level or inside another. Names are unique in a folder, in any letter case.",
        input: z::object([("name", z::string()), ("parentId", id().optional())]),
        output: folder(),
        scope: ToolScope::Either,
        tables: vec!["workflow_folders"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "name": "Sales" })],
        handler: handler(folder_create),
        ..Tool::default()
    });
    let folder_update_tool = workflow_tool(Tool {
        name: "workflows.folders.update",
        title: "Rename or move a workflow folder",
        description: "Renames a folder or moves it into another folder (never into itself or one inside it).",
        input: z::object([("id", id()), ("name", z::string().optional()), ("parentId", id().nullable().optional())]),
        output: folder(),
        scope: ToolScope::Either,
        tables: vec!["workflow_folders"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID, "name": "Sales" })],
        handler: handler(folder_update),
        ..Tool::default()
    });
    let folder_delete_tool = workflow_tool(Tool {
        name: "workflows.folders.delete",
        title: "Delete a workflow folder",
        description: "Deletes a folder. Its workflows and folders move up one level; no workflow is deleted.",
        input: z::object([("id", id())]),
        output: z::object([("id", id()), ("movedWorkflows", z::array(id())), ("movedFolders", z::array(id()))]),
        scope: ToolScope::Either,
        tables: vec!["workflow_folders", "workflows"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(folder_delete),
        ..Tool::default()
    });
    let move_tool = workflow_tool(Tool {
        name: "workflows.move",
        title: "Move workflows to a folder",
        description: "Moves workflows into a folder, or to the top level with folderId null. One result per workflow.",
        input: z::object([("ids", z::array(id()).min(1)), ("folderId", id().nullable())]),
        output: z::object([("results", z::array(item_result()))]),
        scope: ToolScope::Either,
        tables: vec!["workflows"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "ids": [EXAMPLE_ID], "folderId": null })],
        handler: handler(move_workflows),
        ..Tool::default()
    });
    let notes_tool = workflow_tool(Tool {
        name: "workflows.notes.update",
        title: "Change a workflow's notes",
        description: "Sets the workflow's note, a note per step (null removes one) or the sticky notes on the canvas, each with its colour (yellow unless given). Notes travel with the workflow and its file but never change how it runs, and make no version.",
        input: z::object([
            ("workflowId", id()),
            ("workflow", z::string().nullable().optional()),
            ("steps", z::record(z::string(), z::string().nullable()).optional()),
            ("sticky", z::array(z::object([("id", id().optional()), ("text", z::string()), ("nearStepId", key().nullable()), ("color", sticky_colour().optional())])).optional()),
        ]),
        output: notes_schema(),
        scope: ToolScope::Either,
        tables: vec!["workflows"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "workflowId": EXAMPLE_ID, "workflow": "Ask Sam before changing." })],
        handler: handler(notes_update),
        ..Tool::default()
    });
    let list_tool = workflow_tool(Tool {
        name: "workflows.list",
        title: "List workflows",
        asked_as: vec!["which workflows are running", "list workflows", "my workflows", "running workflows", "active workflows", "automations"],
        description: "Use this to find workflows, newest first, by name (q), status, folder (or the top level alone: topLevel), trigger, action (a step kind in the draft: stepKind), who last changed them (updatedBy, a User) or when they were made (createdFrom, createdTo), a page at a time (cursor). Returns each workflow's id, name, status, when it was made and last changed and by whom, with every folder.",
        input: madops_base::kit::list_query::with_query(page_input().extend([
            ("q", z::string().optional()),
            ("status", list_param(workflow_status()).optional()),
            ("folderId", id().optional()),
            ("topLevel", z::query_boolean().optional()),
            ("triggerKind", z::string().optional()),
            ("stepKind", list_param(z::string().min(1)).optional()),
            ("updatedBy", id().optional()),
            ("createdFrom", instant().optional()),
            ("createdTo", instant().optional()),
            ("templateId", id().optional()),
            ("trash", z::query_boolean().optional()),
        ]), "q"),
        output: z::object([("workflows", z::array(workflow_summary())), ("cursor", z::string().nullable()), ("count", z::number().int()), ("folders", z::array(folder()))]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "q": "welcome" })],
        handler: madops_base::kit::list_query::query_as("q", handler(list)),
        ..Tool::default()
    });
    let bulk_tool = workflow_tool(Tool {
        name: "workflows.bulk",
        title: "Act on many workflows",
        description: "Moves, pauses, publishes, drafts or deletes many workflows, with a result for each; a refused publish carries its problems. draft takes each published or paused one back to draft (unpublished: nothing new enrols, and runs going on finish, or end now with stop); one already a draft is kept. Each workflow goes through the tool for its action (workflows.move, workflows.pause, workflows.publish, workflows.unpublish, workflows.delete), with that tool's right and approval: a publish needs the right to publish, and an internal assistant's publish waits for a person. An internal assistant deleting more than 20 needs a person's approval.",
        input: z::object([("ids", z::array(id()).min(1)), ("action", z::enumeration(&["move", "pause", "publish", "draft", "delete"])), ("folderId", id().nullable().optional()), ("stop", z::boolean().optional())]),
        output: z::object([("results", z::array(item_result().extend([("problems", z::array(problem()).default(json!([])))])))]),
        scope: ToolScope::Either,
        tables: vec!["workflows", "workflow_versions", "workflow_enrollments"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        calls: Some(Calls::Only(vec!["workflows.move", "workflows.pause", "workflows.publish", "workflows.unpublish", "workflows.delete"])),
        sensitive: Some(Sensitivity {
            kind: SensitiveKind::BulkDelete,
            applies_to: Some(Arc::new(|input: &Value| input.get("action").and_then(Value::as_str) == Some("delete") && input.get("ids").and_then(Value::as_array).is_some_and(|ids| ids.len() > 20))),
            agents_only: false,
            agents_at_run_time: false,
        }),
        examples: vec![json!({ "ids": [EXAMPLE_ID], "action": "pause" })],
        handler: handler(bulk),
        ..Tool::default()
    });
    let copy_tool = workflow_tool(Tool {
        name: "workflows.copy",
        title: "Copy a workflow",
        description: "Copies a workflow's draft as a new draft named \"<name> (copy)\" unless named. Into another Sub-account (called at Account scope, within the caller's reach), what it names that is not there becomes bindings to choose.",
        input: z::object([("id", id()), ("toSubAccountId", id().optional()), ("name", z::string().optional())]),
        output: workflow(),
        scope: ToolScope::Either,
        tables: vec!["workflows"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Create },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(copy),
        ..Tool::default()
    });
    let steps_copy_tool = workflow_tool(Tool {
        name: "workflows.steps.copy",
        title: "Copy steps into a workflow",
        description: "Copies steps of one workflow into another's draft, with new ids, in the order given, after a chosen step (null: at the start).",
        input: z::object([("fromId", id()), ("stepIds", z::array(key()).min(1)), ("toId", id()), ("afterStepId", key().nullable())]),
        output: workflow(),
        scope: ToolScope::Either,
        tables: vec!["workflows", "workflow_draft_points"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "fromId": EXAMPLE_ID, "stepIds": ["tag1"], "toId": EXAMPLE_ID, "afterStepId": null })],
        handler: handler(steps_copy),
        ..Tool::default()
    });
    vec![folder_create_tool, folder_update_tool, folder_delete_tool, move_tool, notes_tool, list_tool, bulk_tool, copy_tool, steps_copy_tool]
}

pub fn undo_targets() -> Vec<(&'static str, Arc<dyn RecordUndoTarget>)> {
    vec![(FOLDER_KIND, Arc::new(FolderUndo))]
}
