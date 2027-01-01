// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use madops_base::collate::locale_compare;
use madops_base::context::{BusinessEventInput, CallResult, ChangeLine, Ctx, Place as LinePlace, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::{input_json_schema, not_a_guess};
use madops_base::secrets::{PutSecret, secrets};
use madops_base::record::Place;
use madops_base::record::fields::{LoadFields, load_fields};
use madops_base::record::hooks::can_see;
use madops_base::record::merge::CUSTOM_VALUE_FIELD;
use madops_base::record::merge_fields::{canonical_merge_field, merge_key};
use madops_base::record::schemas::list_param;
use madops_base::record::smart_lists::load_smart_list;
use madops_base::record::state::{RecordUndoTarget, Restored, find_records, take_records};
use madops_base::record::tags::{tags_by_ids, tags_called};
use madops_base::record::util::EXAMPLE_ID;
use madops_base::seams::engine::move_enrollments;
use madops_base::shared::templates::{TemplateCard, TemplatePreview, card_matches, template_cards_page, template_list_input};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, CostEstimate, Permission, RoleAction, Spends, Tool, ToolScope, handler};
use madops_base::z;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::catalogue::{CATALOGUE_VERSION, FactSpec, OptionSpec, STEP_SHARED, TRIGGER_CATALOGUE, fact_note, reaches_contact, step_branch_ids, step_summary, trigger_refs};
use crate::code::{CodeOptions, CodeStepError, run_code_step};
use crate::definition::{merge_fields, steps_of, triggers_of};
use crate::inbound::Proof;
use crate::js::Obj;
use crate::listen::Firing;
use crate::other_names::another_crm;
use crate::program::check_id;
use crate::recipes::RECIPES;
use crate::schemas::{STEP_KINDS, STEP_OWN, approval_request, definition, definition_example, id, instant, key, local_time, money, purpose, send_window, step_shared, trigger_listed, use_kind, use_schema};
use crate::send_windows::{WindowRow, windows_of};
use crate::approvals::{APPROVAL_COLUMNS, ApprovalRow, approval_out, log_approval};
use crate::store::{Change, Scope, WorkflowRow, db_of, forbidden, invalid, not_found, parse_definition_value, readable, save_workflow, scope_of, version_of, workflow_or_404};
use crate::tools::approvals::shown_one;
use crate::tools::common::{APP_ACTION_SIGNING, MODULE, catalogue, closed_tool_reason, code_runtime, hook_base, place_of, workflow_tool};
use crate::tools::enrollments::{IN_REACH, WAITS_ON_PROBLEM};
use crate::tools::running::{FiredEvent, SUBJECT_READS, enrol_firings};

pub const CREDENTIAL_KIND: &str = "workflow-credential";
pub const SEND_WINDOW_KIND: &str = "workflow-send-window";
pub use crate::approvals::APPROVAL_KIND;
use madops_base::js::truthy;
use madops_base::json::str_of as str_at;
pub const APP_KIND: &str = "workflow-app-steps";

fn is_uuid(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    parts.len() == 5 && parts.iter().zip([8, 4, 4, 4, 12]).all(|(p, n)| p.len() == n && p.chars().all(|c| c.is_ascii_hexdigit()))
}

async fn live_workflows(db: &Db, scope: &Scope) -> Result<Vec<WorkflowRow>, Error> {
    let rows = db
        .query(
            "SELECT account_id, sub_account_id, id, name, type, folder_id, status, live_version, revision, draft, step_revisions, bindings, notes, inbound, shared, version, created_at, deleted_at
       FROM workflows WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND deleted_at IS NULL ORDER BY created_at, id",
            &[Param::from(&scope.account_id), Param::from(scope.sub_account_id.clone())],
        )
        .await?;
    Ok(rows.iter().map(WorkflowRow::from_row).collect())
}

pub struct UseOf {
    workflow_id: String,
    workflow_name: String,
    pub step_id: Option<String>,
    pub trigger_id: Option<String>,
    pub kind: &'static str,
    pub ref_: String,
}

fn mentions(value: &Value, found: &mut dyn FnMut(&'static str, &str)) {
    match value {
        Value::String(_) => {
            for field in merge_fields(value).iter().map(|name| canonical_merge_field(name)) {
                if let Some(key) = field.strip_prefix("contact.") {
                    found("field", key);
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| mentions(item, found)),
        Value::Object(map) => {
            for (key, inner) in map {
                match (key.as_str(), inner.as_str()) {
                    ("field", Some(field)) => found("field", field.strip_prefix("fields.").unwrap_or(field)),
                    ("from", Some(field)) if str_at(value, "op") == Some("copy") => found("field", field),
                    ("stageId", Some(stage)) => found("stage", stage),
                    ("pipelineId", Some(pipeline)) => found("pipeline", pipeline),
                    _ => mentions(inner, found),
                }
            }
            if str_at(value, "field") == Some("tags") {
                let tags = value.get("value").map(|tags| tags.as_array().map_or(std::slice::from_ref(tags), Vec::as_slice));
                for tag in tags.unwrap_or_default().iter().filter_map(Value::as_str) {
                    found("tag", tag);
                }
            }
        }
        _ => {}
    }
}

fn uses_of(row: &WorkflowRow) -> Result<Vec<UseOf>, Error> {
    Ok(uses_in(&row.id, &row.name, &parse_definition_value(&row.draft)?))
}

pub fn uses_in(workflow_id: &str, workflow_name: &str, draft: &Value) -> Vec<UseOf> {
    let mut out: Vec<UseOf> = Vec::new();
    let mut at = |step_id: Option<&str>, trigger_id: Option<&str>, kind: &'static str, ref_: &str| {
        if out.iter().any(|u| u.step_id.as_deref() == step_id && u.trigger_id.as_deref() == trigger_id && u.kind == kind && u.ref_ == ref_) {
            return;
        }
        out.push(UseOf { workflow_id: workflow_id.to_owned(), workflow_name: workflow_name.to_owned(), step_id: step_id.map(str::to_owned), trigger_id: trigger_id.map(str::to_owned), kind, ref_: ref_.to_owned() });
    };
    for t in triggers_of(draft) {
        let tid = str_at(&t, "id");
        let options = t.get("options").cloned().unwrap_or(Value::Null);
        let kind = str_at(&t, "kind");
        at(None, tid, "trigger", kind.unwrap_or_default());
        if let (Some("tag.added" | "tag.removed"), Some(tag)) = (kind, str_at(&options, "tag")) {
            at(None, tid, "tag", tag);
        }
        for (option, use_kind) in [("formId", "form"), ("calendarId", "calendar"), ("templateId", "template"), ("smartListId", "smart-list"), ("field", "field"), ("pipelineId", "pipeline"), ("kind", "record-kind"), ("fromKind", "record-kind"), ("toKind", "record-kind")] {
            if let Some(value) = str_at(&options, option).filter(|v| !v.is_empty()) {
                at(None, tid, use_kind, value);
            }
        }
    }
    for t in triggers_of(draft) {
        mentions(&t, &mut |kind, ref_| at(None, str_at(&t, "id"), kind, ref_));
    }
    let truthy_str = |v: Option<&Value>| v.and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    for s in steps_of(draft) {
        let sid = str_at(&s, "id");
        let kind = str_at(&s, "kind").unwrap_or("");
        let input = s.get("input").cloned().unwrap_or(Value::Null);
        if kind == "tags" {
            for tag in crate::js::strings(s.get("tags")) {
                at(sid, None, "tag", &tag);
            }
        }
        if kind == "goal"
            && let Some(tag) = truthy_str(s.get("condition").and_then(|c| c.get("tag")))
        {
            at(sid, None, "tag", &tag);
        }
        if kind == "send"
            && let Some(id) = truthy_str(s.get("emailTemplateId"))
        {
            at(sid, None, "template", &id);
        }
        if ["send", "interactive"].contains(&kind) {
            for id in ["templateId", "fallbackTemplateId"].into_iter().filter_map(|key| truthy_str(s.get(key))) {
                at(sid, None, "template", &id);
            }
        }
        if kind == "update" {
            for c in s.get("changes").and_then(Value::as_array).cloned().unwrap_or_default() {
                at(sid, None, "field", &crate::js::string(c.get("field")));
            }
        }
        if kind == "workflow" {
            for id in crate::js::strings(s.get("workflowIds")) {
                at(sid, None, "workflow", &id);
            }
        }
        if kind == "opportunity" {
            at(sid, None, "pipeline", &crate::js::string(s.get("pipelineId")));
        }
        if kind == "find-opportunity"
            && let Some(Value::String(pipeline)) = s.get("pipelineId")
        {
            at(sid, None, "pipeline", pipeline);
        }
        if kind == "tool"
            && str_at(&s, "tool") == Some("calendars.links.create")
            && let Some(calendar) = str_at(&input, "calendarId").filter(|c| !c.is_empty())
        {
            at(sid, None, "calendar", calendar);
        }
        if kind == "book-appointment" {
            at(sid, None, "calendar", &crate::js::string(s.get("calendarId")));
        }
        if kind == "appointment-status"
            && let Some(calendar) = s.get("calendarId").filter(|c| !c.is_null())
        {
            at(sid, None, "calendar", &crate::js::string(Some(calendar)));
        }
        if let Some(from) = str_at(&s, "channelAccountId") {
            at(sid, None, "channel-account", from);
        }
        if kind == "tool"
            && let Some(connection) = str_at(&input, "connectionId")
        {
            at(sid, None, "connection", connection);
        }
        mentions(&s, &mut |kind, ref_| at(sid, None, kind, ref_));
        let mut seen: Vec<String> = Vec::new();
        for name in merge_fields(&s) {
            if seen.contains(&name) {
                continue;
            }
            seen.push(name.clone());
            if name.to_lowercase().starts_with(CUSTOM_VALUE_FIELD) {
                let rest: String = name.chars().skip(CUSTOM_VALUE_FIELD.chars().count()).collect();
                at(sid, None, "custom-value", &rest.to_lowercase());
            }
        }
    }
    let mut senders: Vec<String> = Vec::new();
    if let Some(Value::Object(ids)) = draft.get("settings").and_then(|s| s.get("senders")).and_then(|s| s.get("channelAccountIds")) {
        for id in ids.values().filter_map(Value::as_str) {
            if !senders.iter().any(|s| s == id) {
                senders.push(id.to_owned());
            }
        }
    }
    for id in senders {
        at(None, None, "channel-account", &id);
    }
    out
}

const CREDENTIAL_PURPOSE: &str = "workflows.credential";

fn iso_text(text: &str) -> String {
    date_parse(text).map(iso_ms).unwrap_or_else(|| text.to_owned())
}

fn window_state(row: &WindowRow) -> Obj {
    let mut out = Obj::new();
    out.insert("purpose".into(), json!(row.purpose));
    out.insert("opens".into(), json!(row.opens));
    out.insert("closes".into(), json!(row.closes));
    out.insert("capPerDay".into(), json!(row.cap_per_day));
    out.insert("locked".into(), json!(row.locked));
    out.insert("deletedAt".into(), json!(row.deleted_at.as_deref().map(iso_text)));
    out
}

fn version_or_zero(rows: &[madops_base::db::Row]) -> i64 {
    rows.first().and_then(|r| r.i64("version")).unwrap_or(0)
}

pub struct SendWindowUndo;

#[async_trait]
impl RecordUndoTarget for SendWindowUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("workflows".to_owned(), RoleAction::ManageSettings))
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let rows = db.query("SELECT version FROM workflow_send_windows WHERE account_id = $1 AND id = $2 FOR UPDATE", &[Param::from(&place.account_id), Param::from(record_id)]).await?;
        Ok(rows.first().and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let rows = if state.is_null() {
            db.query("UPDATE workflow_send_windows SET deleted_at = now(), version = version + 1 WHERE account_id = $1 AND id = $2 RETURNING version", &[Param::from(&place.account_id), Param::from(record_id)]).await?
        } else {
            let text = |k: &str| state.get(k).and_then(Value::as_str).map(str::to_owned);
            let cap = state.get("capPerDay").and_then(Value::as_f64).map(|c| (c as i64).to_string());
            let locked = state.get("locked").and_then(Value::as_bool);
            db.query(
                "UPDATE workflow_send_windows SET opens = $3, closes = $4, cap_per_day = $5, locked = $6, deleted_at = $7, version = version + 1 WHERE account_id = $1 AND id = $2 RETURNING version",
                &[Param::from(&place.account_id), Param::from(record_id), Param::from(text("opens")), Param::from(text("closes")), Param::from(cap), Param::from(locked), Param::from(text("deletedAt"))],
            )
            .await?
        };
        Ok(Restored { version: version_or_zero(&rows), also_changed: None, put: None })
    }
}

pub struct CredentialUndo;

#[async_trait]
impl RecordUndoTarget for CredentialUndo {
    fn account(&self) -> Option<(String, RoleAction)> {
        Some(("workflows".to_owned(), RoleAction::Edit))
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let rows = db.query("SELECT version FROM workflow_credentials WHERE account_id = $1 AND id = $2 FOR UPDATE", &[Param::from(&place.account_id), Param::from(record_id)]).await?;
        Ok(rows.first().and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let rows = db
            .query(
                "UPDATE workflow_credentials SET deleted_at = CASE WHEN $3::boolean THEN coalesce(deleted_at, now()) ELSE NULL END, version = version + 1 WHERE account_id = $1 AND id = $2 RETURNING version",
                &[Param::from(&place.account_id), Param::from(record_id), Param::from(state.is_null())],
            )
            .await?;
        Ok(Restored { version: version_or_zero(&rows), also_changed: None, put: None })
    }
}

pub struct ApprovalUndo;

#[async_trait]
impl RecordUndoTarget for ApprovalUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let rows = db
            .query("SELECT version FROM workflow_approval_requests WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &[Param::from(&place.sub_account_id), Param::from(&place.account_id), Param::from(record_id)])
            .await?;
        Ok(rows.first().and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let status = if state.is_null() { "expired".to_owned() } else { crate::js::string(state.get("status")) };
        let decided_by = state.get("decidedBy").filter(|d| truthy(d)).map(stringify);
        let comment = state.get("comment").and_then(Value::as_str).map(str::to_owned);
        let rows = db
            .query(
                "UPDATE workflow_approval_requests SET status = $4, decided_by = $5, comment = $6, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
                &[Param::from(&place.sub_account_id), Param::from(&place.account_id), Param::from(record_id), Param::from(status), Param::from(decided_by), Param::from(comment)],
            )
            .await?;
        Ok(Restored { version: version_or_zero(&rows), also_changed: None, put: None })
    }
}

pub struct AppStepsUndo;

#[async_trait]
impl RecordUndoTarget for AppStepsUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        let rows = db
            .query("SELECT version FROM workflow_app_steps WHERE sub_account_id = $1 AND account_id = $2 AND app_id = $3 FOR UPDATE", &[Param::from(&place.sub_account_id), Param::from(&place.account_id), Param::from(record_id)])
            .await?;
        Ok(rows.first().and_then(|r| r.i64("version")))
    }

    async fn restore(&self, db: &Db, _place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let list = |k: &str| stringify(state.get(k).filter(|v| !v.is_null()).unwrap_or(&json!([])));
        let rows = db
            .query("SELECT workflows_app_steps_restore($1, $2::jsonb, $3::jsonb)::text AS version", &[Param::from(record_id), Param::from(list("triggers")), Param::from(list("actions"))])
            .await?;
        Ok(Restored { version: version_or_zero(&rows), also_changed: None, put: None })
    }
}

pub fn undo_targets() -> Vec<(&'static str, Arc<dyn RecordUndoTarget>)> {
    vec![(CREDENTIAL_KIND, Arc::new(CredentialUndo)), (SEND_WINDOW_KIND, Arc::new(SendWindowUndo)), (APPROVAL_KIND, Arc::new(ApprovalUndo)), (APP_KIND, Arc::new(AppStepsUndo))]
}

fn sent_json_schema(schema: z::Schema) -> Value {
    input_json_schema(&Tool { input: schema, ..Tool::default() })
}

fn with_branch_ids(kind: &str, fields: Value) -> Value {
    let Some(ids) = step_branch_ids(kind).filter(|_| kind != "ai") else { return fields };
    let mut copy = fields;
    let listed = copy
        .get_mut("properties")
        .and_then(|v| v.get_mut("branches"))
        .and_then(|v| v.get_mut("items"))
        .and_then(|v| v.get_mut("properties"))
        .and_then(|v| v.get_mut("id"))
        .and_then(Value::as_object_mut);
    if let Some(listed) = listed {
        listed.insert("enum".into(), json!(ids));
    }
    copy
}

const NAMED_TOOLS_MOST: usize = 20;

const NAMED_TRIGGERS_MOST: usize = 20;

const ROTATED: &str = "workflows.inbound-webhook.rotated";

fn facts_listed(fact: &FactSpec) -> Vec<Value> {
    if fact.type_ != "money" {
        let mut listed = json!({ "name": fact.name, "type": fact.type_ });
        if let Some(kind) = fact.of {
            listed["of"] = json!(kind);
        }
        if let Some(note) = fact_note(fact.name) {
            listed["note"] = json!(note);
        }
        return vec![listed];
    }
    let name = fact.name;
    vec![
        json!({ "name": format!("{name}.money"), "type": "number" }),
        json!({ "name": name, "type": "money", "note": format!("The same amount in millionths, 50010000 for 50.01: right where a Workflow already counts with it, so leave it there, and write {{{{trigger.{name}.money}}}} in anything new.") }),
    ]
}

fn option_listed(kind: &str, option: &OptionSpec) -> Value {
    let mut listed = json!({ "name": option.name, "type": option.type_, "required": option.required });
    if let Some(of) = trigger_refs(kind).iter().find(|r| r.option == option.name && r.option == "channelAccountId") {
        listed["of"] = json!(of.label);
    }
    listed
}

async fn triggers_list(input: Value, _ctx: Ctx) -> Result<Value, Error> {
    if input["otherNames"] == true {
        return Ok(json!({ "catalogueVersion": CATALOGUE_VERSION, "triggers": [], "otherNames": crate::other_names::triggers() }));
    }
    let asked: Option<Vec<String>> = input.get("kinds").filter(|k| !k.is_null()).map(|k| crate::js::strings(Some(k)));
    let triggers: Vec<Value> = match &asked {
        None => TRIGGER_CATALOGUE.iter().map(|t| json!({ "kind": t.kind, "description": t.description })).collect(),
        Some(asked) => TRIGGER_CATALOGUE
            .iter()
            .filter(|t| asked.iter().any(|a| a == t.kind))
            .map(|t| {
                json!({
                    "kind": t.kind,
                    "module": t.module,
                    "description": t.description,
                    "facts": t.facts.iter().flat_map(facts_listed).collect::<Vec<_>>(),
                    "options": t.options.iter().map(|o| option_listed(t.kind, o)).collect::<Vec<_>>(),
                    "noRecord": t.no_record,
                })
            })
            .collect(),
    };
    Ok(json!({ "catalogueVersion": CATALOGUE_VERSION, "triggers": triggers }))
}

const SENDING_STEPS: [&str; 3] = ["send", "interactive", "review-request"];

async fn steps_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if input["otherNames"] == true {
        return Ok(json!({ "shared": { "description": STEP_SHARED }, "steps": [], "otherNames": crate::other_names::steps() }));
    }
    let asked: Option<Vec<String>> = input.get("kinds").filter(|k| !k.is_null()).map(|k| crate::js::strings(Some(k)));
    let mut shared = Map::new();
    shared.insert("description".into(), json!(STEP_SHARED));
    if asked.is_some() {
        shared.insert("fields".into(), sent_json_schema(step_shared()));
    }
    let example = definition_example();
    let example_steps = steps_of(&example);
    let steps: Vec<Value> = STEP_KINDS
        .iter()
        .filter(|kind| asked.as_ref().is_none_or(|a| a.contains(kind)))
        .map(|kind| {
            let description = step_summary(kind).unwrap_or("");
            let own = STEP_OWN.get(kind.as_str());
            match (&asked, own) {
                (Some(_), Some(own)) => {
                    let mut out = Map::new();
                    out.insert("kind".into(), json!(kind));
                    out.insert("description".into(), json!(description));
                    out.insert("fields".into(), with_branch_ids(kind, sent_json_schema(own.clone())));
                    if let Some(example) = example_steps.iter().find(|s| str_at(s, "kind") == Some(kind.as_str())) {
                        out.insert("example".into(), example.clone());
                    }
                    Value::Object(out)
                }
                _ => json!({ "kind": kind, "description": description }),
            }
        })
        .collect();
    let mut told = json!({ "shared": shared, "steps": steps });
    if ctx.tenant.sub_account_id.is_some()
        && asked.is_none_or(|kinds| kinds.iter().any(|kind| SENDING_STEPS.contains(&kind.as_str())))
        && let CallResult::Ok { data, .. } = ctx.tools().call("channel-accounts.list", json!({})).await?
    {
        let accounts = data["channelAccounts"].as_array().into_iter().flatten().map(|a| json!({ "channel": a["channel"], "channelAccountId": a["id"], "name": a["name"], "address": a["address"], "status": a["status"] }));
        let mailboxes = data["mailboxes"].as_array().into_iter().flatten().map(|m| json!({ "channel": "email", "address": m["address"], "status": m["status"] }));
        told["senders"] = accounts.chain(mailboxes).collect();
    }
    Ok(told)
}

fn recipe_card(r: &Value) -> TemplateCard {
    TemplateCard {
        id: crate::js::string(r.get("id")),
        kind: "workflow".to_owned(),
        name: crate::js::string(r.get("name")),
        description: r.get("description").and_then(Value::as_str).map(str::to_owned),
        category: r.get("type").and_then(Value::as_str).map(str::to_owned),
        tags: Vec::new(),
        source: "built-in".to_owned(),
        updated_at: None,
        preview: TemplatePreview::None,
        saved: None,
    }
}

fn needs_app(recipe: &Value) -> Option<&str> {
    recipe["needsApp"].as_str()
}

async fn is_offered(ctx: &Ctx, app: &str) -> bool {
    let found = ctx.tools().call(&format!("{app}.connections.list"), json!({})).await;
    found.ok().and_then(|found| found.data().map(|data| data["available"] == true)).unwrap_or(false)
}

async fn recipes_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let query = input.get("query").and_then(Value::as_str);
    let category = input.get("category").and_then(Value::as_str);
    let source = input.get("source").and_then(Value::as_str);
    let mut found: Vec<&Value> = Vec::new();
    for r in RECIPES.iter().filter(|r| card_matches(&recipe_card(r), query, category, source)) {
        if match needs_app(r) {
            Some(app) => is_offered(&ctx, app).await,
            None => true,
        } {
            found.push(r);
        }
    }
    let mut recipes = Vec::new();
    for r in &found {
        let mut out = r.as_object().cloned().unwrap_or_default();
        out.remove("needsApp");
        out.insert("definition".into(), parse_definition_value(r.get("definition").unwrap_or(&Value::Null))?);
        recipes.push(Value::Object(out));
    }
    let cards: Vec<Value> = found.iter().map(|r| serde_json::to_value(recipe_card(r)).unwrap_or(Value::Null)).collect();
    Ok(json!({ "recipes": recipes, "cards": cards, "nextCursor": null }))
}

async fn tools_list(input: Value, _ctx: Ctx) -> Result<Value, Error> {
    let all = catalogue();
    let q = input.get("q").and_then(Value::as_str).map(str::to_lowercase);
    let names: Option<Vec<String>> = input.get("names").filter(|n| !n.is_null()).map(|n| crate::js::strings(Some(n)));
    let mut found: Vec<&Arc<Tool>> = all
        .iter()
        .filter(|t| names.as_ref().is_none_or(|n| n.iter().any(|x| x == t.name)))
        .filter(|t| t.principals.contains(&PrincipalKind::Workflow) && t.principals.contains(&PrincipalKind::User) && closed_tool_reason(t.name).is_none() && t.ingress.is_none())
        .filter(|t| q.as_ref().is_none_or(|q| t.name.to_lowercase().contains(q.as_str()) || t.title.to_lowercase().contains(q.as_str()) || t.description.to_lowercase().contains(q.as_str())))
        .collect();
    found.sort_by(|a, b| locale_compare(a.name, b.name));
    let tools: Vec<Value> = found
        .iter()
        .map(|t| if names.is_none() { json!({ "name": t.name, "description": t.title }) } else { json!({ "name": t.name, "description": t.description, "input": input_json_schema(t) }) })
        .collect();
    Ok(json!({ "tools": tools }))
}

async fn map_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let rows = live_workflows(db, &scope).await?;
    let failing = db
        .query(
            &format!("SELECT DISTINCT e.workflow_id FROM workflow_enrollments e WHERE e.account_id = $1 AND e.status = 'active' AND {WAITS_ON_PROBLEM} AND e.deleted_at IS NULL AND {IN_REACH}"),
            &[Param::from(&scope.account_id)],
        )
        .await?;
    let failing_ids: HashSet<String> = failing.iter().map(|f| f.string("workflow_id")).collect();
    let mut links = Vec::new();
    for row in &rows {
        for s in readable(parse_definition_value(&row.draft))?.iter().flat_map(steps_of) {
            if str_at(&s, "kind") == Some("workflow") && str_at(&s, "action") == Some("add") {
                for to_id in crate::js::strings(s.get("workflowIds")) {
                    links.push(json!({ "fromId": row.id, "toId": to_id, "stepId": s.get("id").cloned().unwrap_or(Value::Null) }));
                }
            }
        }
    }
    let mut uses = Vec::new();
    for row in &rows {
        for u in readable(uses_of(row))?.into_iter().flatten() {
            uses.push(json!({ "workflowId": u.workflow_id, "workflowName": u.workflow_name, "stepId": u.step_id, "triggerId": u.trigger_id, "kind": u.kind, "ref": u.ref_ }));
        }
    }
    Ok(json!({
        "workflows": rows.iter().map(|r| json!({ "id": r.id, "name": r.name, "status": r.status, "failing": failing_ids.contains(&r.id) })).collect::<Vec<_>>(),
        "links": links,
        "uses": uses,
    }))
}

const PLAIN_FIELDS: [&str; 10] = ["city", "firstName", "lastName", "email", "phone", "dateOfBirth", "companyName", "source", "timeZone", "type"];

async fn usage_find(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let kind = str_at(&input, "kind").unwrap_or("").to_owned();
    let mut ref_ = str_at(&input, "ref").unwrap_or("").to_owned();
    let place = scope.sub_account_id.as_ref().map(|_| place_of(&scope));
    if kind == "tag" && is_uuid(&ref_) {
        let tag = match &place {
            Some(place) => tags_by_ids(db, place, std::slice::from_ref(&ref_), false).await?.into_iter().next(),
            None => None,
        };
        let Some(tag) = tag else { return Err(not_found().into()) };
        ref_ = tag.id;
    }
    if kind == "field"
        && let Some(place) = &place
    {
        let fields = load_fields(db, place, None, LoadFields::default()).await?;
        let field = fields.into_iter().find(|f| f.id == ref_ || f.key == ref_);
        if field.is_none() && !PLAIN_FIELDS.contains(&ref_.as_str()) {
            return Err(not_found().into());
        }
        if let Some(field) = field {
            ref_ = field.key;
        }
    }
    if kind == "smart-list" {
        let found = match &place {
            Some(place) if is_uuid(&ref_) => load_smart_list(db, place, &ref_, false).await?.is_some(),
            _ => false,
        };
        if !found {
            return Err(not_found().into());
        }
    }
    if kind == "workflow" && (!is_uuid(&ref_) || workflow_or_404(db, &scope, &ref_, false, false).await.is_err()) {
        return Err(not_found().into());
    }
    if ["form", "calendar", "template", "channel-account", "connection", "custom-value", "pipeline", "stage", "any-calendar"].contains(&kind.as_str()) && !is_uuid(&ref_) {
        return Err(not_found().into());
    }
    if kind == "custom-value" {
        ref_ = ref_.to_lowercase();
    }
    if kind == "any-calendar" {
        let mut uses = Vec::new();
        for row in live_workflows(db, &scope).await?.iter().filter(|row| row.status == "published") {
            let Some(number) = row.live_version else { continue };
            let Some(live) = version_of(db, &row.account_id, &row.id, number).await? else { continue };
            let Some(live) = readable(parse_definition_value(&live.definition))? else { continue };
            let any = triggers_of(&live).into_iter().find(|t| {
                str_at(t, "kind").is_some_and(|k| k.starts_with("appointment.") || k == "class.place-opened") && t.get("options").and_then(|o| str_at(o, "calendarId")).is_none() && !t.to_string().contains(&ref_)
            });
            if let Some(t) = any {
                uses.push(json!({ "workflowId": row.id, "workflowName": row.name, "stepId": null, "triggerId": t.get("id") }));
            }
        }
        return Ok(json!({ "uses": uses }));
    }
    if kind == "messages" {
        let (trigger, calendar) = ref_.split_once(':').unwrap_or((&ref_, ""));
        let mut uses = Vec::new();
        for row in live_workflows(db, &scope).await?.iter().filter(|row| row.status == "published") {
            let Some(draft) = readable(parse_definition_value(&row.draft))? else { continue };
            let Some(step) = steps_of(&draft).into_iter().find(|s| s.get("disabled") != Some(&Value::Bool(true)) && reaches_contact(s)) else { continue };
            for t in triggers_of(&draft) {
                if str_at(&t, "kind") == Some(trigger) && t.get("options").and_then(|o| str_at(o, "calendarId")).is_none_or(|only| only == calendar) {
                    uses.push(json!({ "workflowId": row.id, "workflowName": row.name, "stepId": step.get("id"), "triggerId": t.get("id") }));
                }
            }
        }
        return Ok(json!({ "uses": uses }));
    }
    let mut found = Vec::new();
    let mut unread = Vec::new();
    for row in live_workflows(db, &scope).await? {
        match readable(uses_of(&row))? {
            Some(uses) => found.extend(uses.into_iter().filter(|u| u.kind == kind)),
            None => unread.push(row),
        }
    }
    let named = [str_at(&input, "ref").unwrap_or("").to_owned(), ref_.clone()];
    if let (Some(place), "tag") = (&place, kind.as_str()) {
        let names: Vec<String> = found.iter().map(|u| u.ref_.clone()).chain([ref_.clone()]).collect();
        let called = tags_called(db, place, &names).await?;
        let meant = |name: &str| called.get(&name.to_lowercase()).map_or_else(|| name.to_lowercase(), |tag| tag.id.clone());
        for u in &mut found {
            u.ref_ = meant(&u.ref_);
        }
        ref_ = meant(&ref_);
    }
    if kind == "field" {
        for u in &mut found {
            u.ref_ = merge_key(&u.ref_);
        }
        ref_ = merge_key(&ref_);
    }
    let mut uses: Vec<Value> = found
        .iter()
        .filter(|u| u.ref_ == ref_)
        .map(|u| json!({ "workflowId": u.workflow_id, "workflowName": u.workflow_name, "stepId": u.step_id, "triggerId": u.trigger_id }))
        .collect();
    let may_use = unread.iter().filter(|row| named.iter().any(|name| stringify(&row.draft).contains(name.as_str())));
    uses.extend(may_use.map(|row| json!({ "workflowId": row.id, "workflowName": row.name, "stepId": null, "triggerId": null })));
    Ok(json!({ "uses": uses }))
}

fn random_text(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    rand::fill(&mut buffer[..]);
    URL_SAFE_NO_PAD.encode(buffer)
}

async fn rotate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = workflow_or_404(db_of(&ctx)?, &scope_of(&ctx), str_at(&input, "workflowId").unwrap_or(""), true, false).await?;
    let trigger_id = str_at(&input, "triggerId").unwrap_or("");
    let trigger = triggers_of(&parse_definition_value(&row.draft)?).into_iter().find(|t| str_at(t, "id") == Some(trigger_id));
    let Some(trigger) = trigger.filter(|t| str_at(t, "kind") == Some("inbound-webhook")) else {
        return Err(invalid("triggerId", format!("{trigger_id} is not an inbound webhook trigger of this workflow.")).into());
    };
    let tid = str_at(&trigger, "id").unwrap_or("").to_owned();
    let token = random_text(24);
    let proof = Proof::asked_by(&trigger);
    let secret = (proof != Proof::Unsigned).then(|| random_text(32));
    let header = match proof {
        Proof::Header(name) => Some(name),
        _ => None,
    };
    let mut inbound = row.inbound.clone();
    let fields = inbound.get(&tid).and_then(|hook| hook.get("fields")).cloned();
    inbound.insert(tid.clone(), json!({ "token": token, "secret": secret, "header": header, "fields": fields }));
    let next = save_workflow(&ctx, &row, Change { inbound: Some(inbound), ..Change::default() }).await?;
    let connection_of = |inbound: &Obj| inbound.get(&tid).and_then(|h| h.get("connectionId")).cloned().unwrap_or(Value::Null);
    let mut data = Map::new();
    data.insert("workflowId".into(), json!(row.id));
    data.insert("triggerId".into(), json!(tid));
    data.insert("revokedConnectionId".into(), connection_of(&row.inbound));
    data.insert("connectionId".into(), connection_of(&next.inbound));
    data.insert("tokenHash".into(), json!(Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>()));
    ctx.activity.event(BusinessEventInput::new(ROTATED, data));
    Ok(json!({ "url": format!("{}/hooks/workflows/{token}", hook_base()), "secret": secret, "header": header }))
}

async fn credentials_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let scope = scope_of(&ctx);
    let name = madops_base::z::js_trim(str_at(&input, "name").unwrap_or("")).to_owned();
    if name.is_empty() {
        return Err(invalid("name", "A credential needs a name.").into());
    }
    let refresh = input.get("refresh").filter(|r| !r.is_null());
    let kind = str_at(&input, "kind").unwrap_or("");
    if kind == "oauth2" && refresh.is_none() {
        return Err(invalid("refresh", "An OAuth 2 credential needs where to refresh it and its refresh token.").into());
    }
    let db = db_of(&ctx)?;
    let secret_id = secrets::put(db, PutSecret { purpose: CREDENTIAL_PURPOSE.to_owned(), value: str_at(&input, "secret").unwrap_or("").to_owned(), sub_account_id: None }).await?;
    let refresh_id = match refresh {
        Some(refresh) => Some(secrets::put(db, PutSecret { purpose: CREDENTIAL_PURPOSE.to_owned(), value: crate::js::string(refresh.get("token")), sub_account_id: None }).await?),
        None => None,
    };
    let rows = db
        .query(
            "INSERT INTO workflow_credentials (account_id, sub_account_id, id, name, kind, secret_id, refresh_url, refresh_token_id, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id, name, kind, created_at, version",
            &[
                Param::from(&scope.account_id),
                Param::from(scope.sub_account_id.clone()),
                Param::from(new_id()),
                Param::from(&name),
                Param::from(kind),
                Param::from(&secret_id),
                Param::from(refresh.and_then(|r| str_at(r, "url"))),
                Param::from(refresh_id),
                Param::from(str_at(&input, "expiresAt")),
            ],
        )
        .await?;
    let Some(row) = rows.first() else { return Err(Error::other("the credential was not stored")) };
    let (id, stored_name, stored_kind) = (row.string("id"), row.string("name"), row.string("kind"));
    let mut after = Obj::new();
    after.insert("name".into(), json!(stored_name));
    after.insert("kind".into(), json!(stored_kind));
    let mut line = ChangeLine::new(CREDENTIAL_KIND, id.clone(), None, Some(after), None, row.i64("version").unwrap_or(0));
    line.sub_account = LinePlace::of(scope.sub_account_id.clone());
    ctx.activity.change(line);
    Ok(json!({ "id": id, "name": stored_name, "kind": stored_kind, "createdAt": iso_text(&row.string("created_at")) }))
}

async fn credentials_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let scope = scope_of(&ctx);
    let rows = db_of(&ctx)?
        .query(
            "SELECT id, name, kind, created_at, expires_at FROM workflow_credentials
          WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND deleted_at IS NULL ORDER BY created_at DESC, id DESC",
            &[Param::from(&scope.account_id), Param::from(scope.sub_account_id.clone())],
        )
        .await?;
    let credentials: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.string("id"),
                "name": r.string("name"),
                "kind": r.string("kind"),
                "createdAt": iso_text(&r.string("created_at")),
                "expiresAt": crate::store::opt_str(r, "expires_at").map(|e| iso_text(&e)),
            })
        })
        .collect();
    Ok(json!({ "credentials": credentials }))
}

async fn code_run(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let workflow_id = str_at(&input, "workflowId").unwrap_or("").to_owned();
    if ctx.tenant.principal.kind != PrincipalKind::Workflow || !ctx.tenant.principal.id.starts_with(&workflow_id) {
        return Err(forbidden("Only the workflow a code step belongs to runs it.", None).into());
    }
    let db = db_of(&ctx)?;
    let row = workflow_or_404(db, &scope_of(&ctx), &workflow_id, false, false).await?;
    let asked = input.get("version").and_then(Value::as_f64).map(|v| v as i64);
    let number = asked.or(row.live_version);
    let version = match number {
        Some(number) => version_of(db, &row.account_id, &row.id, number).await?,
        None => None,
    };
    if let Some(asked) = asked
        && version.is_none()
    {
        return Err(invalid("version", format!("This workflow has no version {asked}.")).into());
    }
    let step_id = str_at(&input, "stepId").unwrap_or("");
    let source = version.as_ref().map(|v| &v.definition).unwrap_or(&row.draft);
    let step = steps_of(&parse_definition_value(source)?).into_iter().find(|s| str_at(s, "id") == Some(step_id));
    let Some(step) = step.filter(|s| str_at(s, "kind") == Some("code")) else { return Err(invalid("stepId", format!("{step_id} is not a code step of this workflow.")).into()) };
    let inputs = input.get("inputs").and_then(Value::as_object).cloned().unwrap_or_default();
    let scope = Scope { account_id: row.account_id.clone(), sub_account_id: row.sub_account_id.clone() };
    match run_code_step(&ctx, &scope, &step, inputs, CodeOptions::default()).await {
        Ok(outcome) => {
            let run = outcome.run;
            let cost = outcome.cost.map(|(amount, currency)| json!({ "amountMicros": amount, "currency": currency }));
            Ok(json!({ "outputs": if run.ok { run.outputs.map(Value::Object).unwrap_or(Value::Null) } else { Value::Null }, "error": run.error, "cost": cost, "printed": run.printed }))
        }
        Err(error) => {
            let Some(failed) = CodeStepError::of(&error) else { return Err(error) };
            if code_runtime().is_none() {
                return Err(Error::Tool(ToolError::new(ErrorCode::Internal, failed.message)));
            }
            Ok(json!({ "outputs": null, "error": failed.message, "cost": { "amountMicros": 0, "currency": "USD" }, "printed": [] }))
        }
    }
}

async fn app_steps(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if ctx.tenant.principal.kind != PrincipalKind::App {
        return Err(forbidden("Only an App registers workflow steps.", None).into());
    }
    let scope = scope_of(&ctx);
    let db = db_of(&ctx)?;
    let app_id = ctx.tenant.principal.id.clone();
    let old = db
        .query(
            "SELECT triggers, actions, version, signing_secret_id FROM workflow_app_steps WHERE sub_account_id = $1 AND account_id = $2 AND app_id = $3 FOR UPDATE",
            &[Param::from(scope.sub_account_id.clone()), Param::from(&scope.account_id), Param::from(&app_id)],
        )
        .await?;
    let old = old.first();
    let triggers = input.get("triggers").and_then(Value::as_array).cloned().unwrap_or_default();
    let actions = input.get("actions").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut signing_secret: Option<String> = None;
    let mut secret_id: Option<String> = None;
    if !actions.is_empty() && old.and_then(|o| crate::store::opt_str(o, "signing_secret_id")).filter(|s| !s.is_empty()).is_none() {
        let secret = random_text(32);
        secret_id = Some(secrets::put(db, PutSecret { purpose: APP_ACTION_SIGNING.to_owned(), value: secret.clone(), sub_account_id: None }).await?);
        signing_secret = Some(secret);
    }
    let rows = db
        .query(
            "SELECT workflows_app_steps_put($1::jsonb, $2::jsonb, $3::uuid)::text AS version",
            &[Param::from(stringify(&Value::Array(triggers.clone()))), Param::from(stringify(&Value::Array(actions.clone()))), Param::from(secret_id)],
        )
        .await?;
    let before = old.map(|o| {
        let mut b = Obj::new();
        b.insert("triggers".into(), o.value("triggers"));
        b.insert("actions".into(), o.value("actions"));
        b
    });
    let mut after = Obj::new();
    after.insert("triggers".into(), Value::Array(triggers.clone()));
    after.insert("actions".into(), Value::Array(actions.clone()));
    ctx.activity.change(ChangeLine::new(APP_KIND, app_id.clone(), before, Some(after), old.and_then(|o| o.i64("version")), rows.first().and_then(|r| r.i64("version")).unwrap_or(1)));
    let mut enrolled: Vec<String> = Vec::new();
    if let Some(event) = input.get("event").filter(|e| !e.is_null()) {
        let event_key = str_at(event, "key").unwrap_or("").to_owned();
        let before_triggers: Vec<Value> = old.map(|o| o.value("triggers")).and_then(|t| t.as_array().cloned()).unwrap_or_default();
        if !triggers.iter().chain(before_triggers.iter()).any(|t| str_at(t, "key") == Some(event_key.as_str())) {
            return Err(invalid("event.key", format!("This App registers no trigger \"{event_key}\".")).into());
        }
        let record_id = str_at(event, "recordId").unwrap_or("").to_owned();
        let place = place_of(&scope);
        take_records(db, &place, std::slice::from_ref(&record_id), &[]).await?;
        let found = find_records(db, &place, std::slice::from_ref(&record_id), false).await?;
        let Some(record) = found.get(&record_id).filter(|r| r.deleted_at.is_none() && can_see(&ctx, Some(&r.id), r.owner_id.as_deref(), &r.follower_ids)) else {
            return Err(not_found().into());
        };
        let mut facts = event.get("facts").and_then(Value::as_object).cloned().unwrap_or_default();
        facts.insert("appId".into(), json!(app_id));
        facts.insert("key".into(), json!(event_key));
        let firing = Firing { kind: "app.event".to_owned(), record_kind: Some(record.kind.clone()), record_id: Some(record.id.clone()), facts, values: None, withheld: None, needs: None };
        let fired = enrol_firings(&ctx, &FiredEvent { event_id: new_id(), type_: "app.event".to_owned(), record_kind: None, record_id: Some(record.id.clone()), occurred_at: None, activity_id: None, by: None }, &[firing]).await?;
        enrolled = fired.into_iter().map(|e| e.enrollment_id).collect();
    }
    let mut out = Map::new();
    out.insert("appId".into(), json!(app_id));
    out.insert("triggers".into(), Value::Array(triggers.iter().map(|t| t.get("key").cloned().unwrap_or(Value::Null)).collect()));
    out.insert("actions".into(), Value::Array(actions.iter().map(|a| a.get("key").cloned().unwrap_or(Value::Null)).collect()));
    out.insert("enrolled".into(), json!(enrolled));
    if let Some(secret) = signing_secret {
        out.insert("signingSecret".into(), json!(secret));
    }
    Ok(Value::Object(out))
}

async fn app_steps_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let scope = scope_of(&ctx);
    let rows = db_of(&ctx)?
        .query("SELECT app_id, triggers, actions FROM workflow_app_steps WHERE sub_account_id = $1 AND account_id = $2 ORDER BY app_id", &[Param::from(scope.sub_account_id.clone()), Param::from(&scope.account_id)])
        .await?;
    if rows.is_empty() {
        return Ok(json!({ "apps": [] }));
    }
    let data = match ctx.tools().call("apps.list", json!({})).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) if error.code == ErrorCode::UnknownTool => return Ok(json!({ "apps": [] })),
        CallResult::Err(error) => return Err(Error::Tool(error)),
    };
    let names: Vec<(String, String)> = data
        .get("apps")
        .and_then(Value::as_array)
        .map(|apps| apps.iter().filter(|a| str_at(a, "status") == Some("active")).map(|a| (crate::js::string(a.get("id")), crate::js::string(a.get("name")))).collect())
        .unwrap_or_default();
    let list = |value: Value| -> Vec<Value> { value.as_array().map(|items| items.iter().filter(|v| v.is_object()).cloned().collect()).unwrap_or_default() };
    let text = |value: Option<&Value>| value.and_then(Value::as_str).unwrap_or("").to_owned();
    let texts = |value: Option<&Value>| crate::js::strings(value);
    let mut apps = Vec::new();
    for row in &rows {
        let app_id = row.string("app_id");
        let Some((_, name)) = names.iter().rev().find(|(id, _)| *id == app_id) else { continue };
        apps.push(json!({
            "appId": app_id,
            "name": name,
            "triggers": list(row.value("triggers")).iter().map(|t| json!({ "key": text(t.get("key")), "name": text(t.get("name")), "facts": texts(t.get("facts")) })).collect::<Vec<_>>(),
            "actions": list(row.value("actions")).iter().map(|a| json!({ "key": text(a.get("key")), "name": text(a.get("name")), "fields": texts(a.get("fields")) })).collect::<Vec<_>>(),
        }));
    }
    Ok(json!({ "apps": apps }))
}

async fn approval_request_file(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let enrollment_id = str_at(&input, "enrollmentId").unwrap_or("");
    let found = db
        .query("SELECT workflow_id, version FROM workflow_enrollments WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[Param::from(scope.sub_account_id.clone()), Param::from(&scope.account_id), Param::from(enrollment_id)])
        .await?;
    let Some(enrollment) = found.first().filter(|e| ctx.tenant.principal.id.starts_with(&e.string("workflow_id"))) else {
        return Err(forbidden("Only the workflow of that step files its approval request.", None).into());
    };
    let workflow_id = enrollment.string("workflow_id");
    let versions = db
        .query(
            "SELECT definition FROM workflow_versions WHERE account_id = $1 AND workflow_id = $2 AND number = $3",
            &[Param::from(&scope.account_id), Param::from(&workflow_id), Param::from(enrollment.i64("version").unwrap_or(0).to_string())],
        )
        .await?;
    let definition = versions.first().map(|v| v.value("definition")).filter(|d| !d.is_null()).unwrap_or_else(|| json!({}));
    let step_id = str_at(&input, "stepId").unwrap_or("");
    let step = steps_of(&parse_definition_value(&definition)?).into_iter().find(|s| str_at(s, "id") == Some(step_id));
    let Some(step) = step.filter(|s| str_at(s, "kind") == Some("approval")) else { return Err(invalid("stepId", format!("{step_id} is not an approval step of this workflow.")).into()) };
    let wait_hours = step.get("waitHours").and_then(Value::as_f64).unwrap_or(0.0);
    let expires = iso_ms(ctx.now() + (wait_hours * 3_600_000.0) as i64);
    let rows = db
        .query(
            &format!(
                "INSERT INTO workflow_approval_requests (sub_account_id, account_id, id, workflow_id, enrollment_id, step_id, status, approver_ids, subject, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6, 'waiting', $7, $8, $9)
         ON CONFLICT (sub_account_id, account_id, enrollment_id, step_id) DO UPDATE SET id = excluded.id, status = 'waiting', told_ids = '{{}}', approver_ids = excluded.approver_ids, subject = excluded.subject,
            decided_by = NULL, decided_at = NULL, shown = NULL, comment = NULL, created_at = now(), expires_at = excluded.expires_at, version = workflow_approval_requests.version + 1
         RETURNING {APPROVAL_COLUMNS}"
            ),
            &[
                Param::from(scope.sub_account_id.clone()),
                Param::from(&scope.account_id),
                Param::from(new_id()),
                Param::from(&workflow_id),
                Param::from(enrollment_id),
                Param::from(str_at(&step, "id")),
                Param::array(&crate::js::strings(step.get("approverIds"))),
                Param::from(str_at(&step, "subject")),
                Param::from(expires),
            ],
        )
        .await?;
    let row = ApprovalRow::from_row(rows.first().ok_or_else(|| Error::other("the approval request was not stored"))?);
    log_approval(&ctx, None, &row);
    Ok(approval_out(&row))
}

async fn approval_decide(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if ctx.tenant.principal.kind != PrincipalKind::User || ctx.tenant.principal.on_behalf_of.is_some() {
        return Err(forbidden("Only a named approver decides an approval step; assistants never can.", None).into());
    }
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let rows = db
        .query(
            &format!("SELECT {APPROVAL_COLUMNS} FROM workflow_approval_requests WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE"),
            &[Param::from(scope.sub_account_id.clone()), Param::from(&scope.account_id), Param::from(str_at(&input, "id"))],
        )
        .await?;
    let Some(row) = rows.first().map(ApprovalRow::from_row) else { return Err(not_found().into()) };
    let Some(now) = shown_one(&ctx, &row.id).await? else {
        return Err(forbidden("You are not one of the approvers this step names.", None).into());
    };
    let decided = if str_at(&input, "decision") == Some("approve") { "approved" } else { "rejected" };
    if row.status == decided && row.decided_by["id"] == ctx.tenant.principal.id.as_str() {
        return Ok(kept(&ctx, approval_out(&row)));
    }
    match str_at(&now, "status") {
        Some("waiting") => {}
        Some("withdrawn") => return Err(invalid("id", "Nothing waits for this answer any more: the workflow ended or went on.").into()),
        said => {
            let by = str_at(&now, "decider").map(|name| format!(" by {name}")).unwrap_or_default();
            return Err(invalid("id", format!("This request is already {}{by}.", said.unwrap_or("over"))).into());
        }
    }
    let subject = str_at(&now, "subject").unwrap_or_default();
    let seen = str_at(&input, "seen");
    if seen.is_some() && seen != str_at(&now, "seen") {
        let about = str_at(&now, "recordName").map(|name| format!(", for {name}")).unwrap_or_default();
        return Err(invalid("seen", format!("This changed since you saw it. It now asks: “{subject}”{about}. Look again, then answer.")).into());
    }
    let updated = db
        .query(
            &format!("UPDATE workflow_approval_requests SET status = $4, decided_by = $5, comment = $6, shown = $7, decided_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {APPROVAL_COLUMNS}"),
            &[
                Param::from(scope.sub_account_id.clone()),
                Param::from(&scope.account_id),
                Param::from(&row.id),
                Param::from(decided),
                Param::from(stringify(&json!({ "kind": "user", "id": ctx.tenant.principal.id }))),
                Param::from(str_at(&input, "comment")),
                Param::from(seen.map(|_| subject)),
            ],
        )
        .await?;
    let next = ApprovalRow::from_row(updated.first().ok_or_else(|| Error::other("the approval request went missing while locked"))?);
    log_approval(&ctx, Some(&row), &next);
    move_enrollments(db, std::slice::from_ref(&next.enrollment_id), &check_id(&next.step_id), ctx.tenant.caused_at.as_deref()).await?;
    Ok(approval_out(&next))
}

async fn windows_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    Ok(json!({ "windows": windows_of(db_of(&ctx)?, &scope_of(&ctx)).await? }))
}

const WINDOW_COLUMNS: &str = "id, sub_account_id, purpose, opens, closes, cap_per_day, locked, version, deleted_at";

async fn windows_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let window = input.get("window");
    if let Some(Value::Object(w)) = window {
        let opens = w.get("opens").and_then(Value::as_str).unwrap_or("");
        let closes = w.get("closes").and_then(Value::as_str).unwrap_or("");
        if closes <= opens {
            return Err(Error::Tool(ToolError::new(ErrorCode::InvalidInput, format!("The window closes at {closes}, before it opens at {opens}.")).with_fields(vec![
                FieldProblem::new("window.closes", "It closes before it opens."),
                FieldProblem::new("window.opens", "It opens after it closes."),
            ])));
        }
    }
    let lock = input.get("lock").and_then(Value::as_bool);
    let purpose_text = str_at(&input, "purpose").unwrap_or("").to_owned();
    if lock == Some(true) && scope.sub_account_id.is_some() {
        return Err(invalid("lock", "Only the Account locks a send window, at Account scope.").into());
    }
    let inherited = if scope.sub_account_id.is_some() {
        db.query(
            &format!("SELECT {WINDOW_COLUMNS} FROM workflow_send_windows WHERE account_id = $1 AND sub_account_id IS NULL AND purpose = $2 AND deleted_at IS NULL"),
            &[Param::from(&scope.account_id), Param::from(&purpose_text)],
        )
        .await?
        .first()
        .map(WindowRow::from_row)
    } else {
        None
    };
    if inherited.as_ref().is_some_and(|row| row.locked) {
        return Err(forbidden(format!("The Account set the {purpose_text} send window and does not allow Sub-accounts to change it."), None).into());
    }
    let found = db
        .query(
            &format!("SELECT {WINDOW_COLUMNS} FROM workflow_send_windows WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND purpose = $3 FOR UPDATE"),
            &[Param::from(&scope.account_id), Param::from(scope.sub_account_id.clone()), Param::from(&purpose_text)],
        )
        .await?;
    let old = found.first().map(WindowRow::from_row);
    let live = old.as_ref().filter(|o| o.deleted_at.is_none());
    let current = live.or(inherited.as_ref());
    let (opens, closes) = match window {
        None => (current.and_then(|l| l.opens.clone()), current.and_then(|l| l.closes.clone())),
        Some(w) => (w.get("opens").and_then(Value::as_str).map(str::to_owned), w.get("closes").and_then(Value::as_str).map(str::to_owned)),
    };
    let cap: Option<i64> = match input.get("capPerDay") {
        None => current.and_then(|l| l.cap_per_day),
        Some(c) => c.as_f64().map(|c| c as i64),
    };
    let locked = lock.or(live.map(|l| l.locked)).unwrap_or(false);
    let unchanged = match live {
        Some(row) => row.opens == opens && row.closes == closes && row.cap_per_day == cap && row.locked == locked,
        None if scope.sub_account_id.is_some() => window.is_none() && input.get("capPerDay").is_none(),
        None => purpose_text == "marketing" && opens.is_none() && cap.is_none() && !locked,
    };
    if unchanged {
        return Ok(kept(&ctx, json!({ "windows": windows_of(db, &scope).await? })));
    }
    let cap_param = Param::from(cap.map(|c| c.to_string()));
    let rows = match &old {
        Some(old) => {
            db.query(
                &format!("UPDATE workflow_send_windows SET opens = $3, closes = $4, cap_per_day = $5, locked = $6, deleted_at = NULL, version = version + 1 WHERE account_id = $1 AND id = $2 RETURNING {WINDOW_COLUMNS}"),
                &[Param::from(&scope.account_id), Param::from(&old.id), Param::from(opens.clone()), Param::from(closes.clone()), cap_param, Param::from(locked)],
            )
            .await?
        }
        None => {
            db.query(
                &format!("INSERT INTO workflow_send_windows (account_id, id, sub_account_id, purpose, opens, closes, cap_per_day, locked) VALUES ($1, $2, $8, $3, $4, $5, $6, $7) RETURNING {WINDOW_COLUMNS}"),
                &[Param::from(&scope.account_id), Param::from(new_id()), Param::from(&purpose_text), Param::from(opens.clone()), Param::from(closes.clone()), cap_param, Param::from(locked), Param::from(scope.sub_account_id.clone())],
            )
            .await?
        }
    };
    let next = WindowRow::from_row(rows.first().ok_or_else(|| Error::other("the send window was not stored"))?);
    let mut line = ChangeLine::new(SEND_WINDOW_KIND, next.id.clone(), live.map(window_state), Some(window_state(&next)), old.as_ref().map(|o| o.version), next.version);
    line.sub_account = LinePlace::of(scope.sub_account_id.clone());
    ctx.activity.change(line);
    Ok(json!({ "windows": windows_of(db, &scope).await? }))
}

static RECIPES_OUTPUT: LazyLock<z::Schema> = LazyLock::new(|| {
    let page = template_cards_page();
    let shape: Vec<(String, z::Schema)> = page.shape().map(<[(String, z::Schema)]>::to_vec).unwrap_or_default();
    z::object([("recipes", z::array(z::object([("id", z::string()), ("name", z::string()), ("description", z::string()), ("type", z::string()), ("definition", definition())])))])
        .extend(shape.iter().map(|(k, s)| (k.as_str(), s.clone())))
});

fn other_names() -> (&'static str, z::Schema) {
    ("otherNames", z::boolean().optional())
}

fn other_names_list() -> (&'static str, z::Schema) {
    ("otherNames", z::array(z::object([("theirs", z::string()), ("kind", z::string().optional()), ("note", z::string().optional())])).optional())
}

pub fn tools() -> Vec<Tool> {
    let triggers = workflow_tool(Tool {
        name: "workflows.triggers.list",
        title: "List trigger kinds",
        description: concat!("Every trigger a workflow may start on, from one published catalogue. With no kinds it answers each kind and one line saying when it starts. With kinds (at most 20) it answers those kinds in full: the module whose events start it, the facts it hands steps as {{trigger.<fact>}} (an amount, as {{trigger.amount.money}}, says $50.01 in a message and is 50.01 in a sum, a code step, a webhook or a condition), its options, and whether it starts without a Record; a kind the catalogue does not have is left out. An option left out lets everything in, so set one only to narrow the trigger: a message trigger hears every Channel until channel names one. A trigger's filter tests its facts and the Record's fields: { \"field\": \"trigger.formName\", \"op\": \"is\", \"value\": \"Free visit\" }, or several in { \"all\": [...] } or { \"any\": [...] }. To move a Workflow from ", another_crm!(), ", otherNames answers instead which trigger there is which here."),
        input: z::object([(
            "kinds",
            list_param(z::string().min(1))
                .pipe(z::array(z::string()).max(NAMED_TRIGGERS_MOST))
                .optional()
                .describe("The trigger kinds to answer in full, with their facts and options. Left out: every kind, by name and one line."),
        ), other_names()]),
        output: z::object([("catalogueVersion", z::string()), ("triggers", z::array(trigger_listed())), other_names_list()]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({}), json!({ "kinds": ["contact.created", "opportunity.stage-entered"] })],
        handler: handler(triggers_list),
        ..Tool::default()
    });
    let steps = workflow_tool(Tool {
        name: "workflows.steps.list",
        title: "List step kinds",
        description: concat!("Every kind of step a Workflow definition may hold. With no kinds it answers each kind's name and one line saying what it does. With kinds it answers those kinds with their fields as a JSON Schema, made from the schemas a definition is checked with, and one worked example where there is one. shared says once the fields every step has, which no kind's fields repeat. senders is what messages can go from in this Sub-account. To move a Workflow from ", another_crm!(), ", otherNames answers instead which action or setting there is which here."),
        input: z::object([(
            "kinds",
            list_param(z::enumeration(&STEP_KINDS.iter().map(String::as_str).collect::<Vec<_>>())).optional().describe("The step kinds to answer with their fields. Left out: every kind, by name and one line."),
        ), other_names()]),
        output: z::object([
            ("shared", z::object([("description", z::string()), ("fields", z::unknown().optional())])),
            ("steps", z::array(z::object([("kind", z::string()), ("description", z::string()), ("fields", z::unknown().optional()), ("example", z::unknown().optional())]))),
            (
                "senders",
                z::array(z::object([("channel", z::string()), ("channelAccountId", z::string().optional()), ("name", z::string().optional()), ("address", z::string().nullable()), ("status", z::string())])).optional(),
            ),
            other_names_list(),
        ]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({}), json!({ "kinds": ["wait", "tags"] })],
        handler: handler(steps_list),
        ..Tool::default()
    });
    let recipes = workflow_tool(Tool {
        name: "workflows.recipes.list",
        title: "List ready-made workflows",
        description: "Ready-made workflows to start from (a missed call texted back, a new lead followed up, a review asked for after a visit, and more; one that needs a work app is listed where that app can be connected): each with its name, what it does, its type (Purpose) and its whole definition, which workflows.create takes as from with that type. The draft it makes is changed like any other before it is published. Also as template cards (cards: category is the type).",
        input: template_list_input(),
        output: RECIPES_OUTPUT.clone(),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        includes: vec!["notion.connections.list"],
        examples: vec![json!({})],
        handler: handler(recipes_list),
        ..Tool::default()
    });
    let tools = workflow_tool(Tool {
        name: "workflows.tools.list",
        title: "List the tools a step may call",
        description: "The tools a workflow may call as steps; never one that erases data or is closed to workflows. With no names it answers each tool's name and one line saying what it does. With names (at most 20) it answers those tools with their full description and their input as a JSON Schema, which a tool step's input follows; a name a workflow may not call is left out. q matches the name, the line or the description.",
        input: madops_base::kit::list_query::with_query(z::object([
            ("q", z::string().optional()),
            (
                "names",
                list_param(z::string().min(1)).pipe(z::array(z::string()).max(NAMED_TOOLS_MOST)).optional().describe("The tools to answer in full, with their input. Left out: every tool, by name and one line."),
            ),
        ]), "q"),
        output: z::object([("tools", z::array(z::object([("name", z::string()), ("description", z::string()), ("input", z::unknown().optional())])))]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "q": "tag" }), json!({ "names": ["records.tags.add"] })],
        handler: madops_base::kit::list_query::query_as("q", handler(tools_list)),
        ..Tool::default()
    });
    let map = workflow_tool(Tool {
        name: "workflows.map.get",
        title: "Read how workflows connect",
        description: "Every workflow with its status and whether it is failing, the steps that add Records to other workflows, and what each uses (tags by name, the rest by id).",
        input: z::object([]),
        output: z::object([
            ("workflows", z::array(z::object([("id", id()), ("name", z::string()), ("status", z::enumeration(&["draft", "published", "paused", "unpublished"])), ("failing", z::boolean())]))),
            ("links", z::array(z::object([("fromId", id()), ("toId", id()), ("stepId", key())]))),
            ("uses", z::array(use_schema().extend([("kind", use_kind()), ("ref", z::string())]))),
        ]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(map_get),
        ..Tool::default()
    });
    let usage = workflow_tool(Tool {
        name: "workflows.usage.find",
        title: "Find where something is used",
        description: "The workflows, and the exact steps and triggers, that use a tag (by name or id), form, Calendar, template, field, smart list, workflow, Channel account (a step sends from it, or it is a default sender), connection (a tool step acts through it, such as a Slack or Linear connection), custom value (a step inserts it), pipeline (a trigger watches it, or a step adds Opportunities to it), pipeline stage or kind of Record (a trigger starts on its Records: \"contact\", or a custom object's \"custom:<object id>\"), or a kind of trigger (\"sentry.issue\"). Kind messages finds the published workflows that start on a trigger and write to or call the Contact: \"appointment.cancelled\", or \"appointment.cancelled:<Calendar id>\" for one Calendar. Kind any-calendar finds the published workflows that start on any Calendar's appointments or class places and don't name the one given by id.",
        input: z::object([("kind", use_kind()), ("ref", z::string())]),
        output: z::object([("uses", z::array(use_schema()))]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "kind": "tag", "ref": "vip" })],
        handler: handler(usage_find),
        ..Tool::default()
    });
    let rotate_tool = workflow_tool(Tool {
        name: "workflows.inbound-webhooks.rotate",
        title: "Rotate an inbound webhook's address",
        description: "Gives an inbound webhook trigger a new address and, when it requires signatures, a new signing secret, or, when it asks for a secret header, that header's name and its new value; each secret is shown once. The old address stops answering at once.",
        input: z::object([("workflowId", id()), ("triggerId", key())]),
        output: z::object([("url", madops_base::kit::bearer_text(z::string())), ("secret", z::string().nullable()), ("header", z::string().nullable())]),
        shown_once: vec!["url", "secret"],
        ends_access: Some(("journaled", ROTATED)),
        scope: ToolScope::Either,
        tables: vec!["workflows"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "workflowId": EXAMPLE_ID, "triggerId": "hook" })],
        handler: handler(rotate),
        ..Tool::default()
    });
    let credentials = workflow_tool(Tool {
        name: "workflows.credentials.create",
        title: "Store a credential for webhook steps",
        description: "Stores a secret a webhook step sends (a bearer token, basic sign-in, a header or OAuth 2). It is encrypted and never shown again, to anyone.",
        input: z::object([
            ("name", z::string()),
            ("kind", z::enumeration(&["bearer", "basic", "header", "oauth2"])),
            ("secret", not_a_guess(z::string().min(1))),
            ("refresh", z::object([("url", z::string().url()), ("token", not_a_guess(z::string().min(1)))]).optional()),
            ("expiresAt", instant().optional()),
        ]),
        output: z::object([("id", id()), ("name", z::string()), ("kind", z::string()), ("createdAt", instant())]),
        scope: ToolScope::Either,
        tables: vec!["workflow_credentials"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "name": "Hooks token", "kind": "bearer", "secret": "example-token" })],
        handler: handler(credentials_create),
        ..Tool::default()
    });
    let credentials_list_tool = workflow_tool(Tool {
        name: "workflows.credentials.list",
        title: "List credentials for webhook steps",
        description: "The credentials stored here for webhook steps, newest first: each one's id, name, kind (bearer, basic, header or OAuth 2), when it was stored and when it expires. Never a secret.",
        input: z::object([]),
        output: z::object([("credentials", z::array(z::object([("id", id()), ("name", z::string()), ("kind", z::string()), ("createdAt", instant()), ("expiresAt", instant().nullable())])))]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(credentials_list),
        ..Tool::default()
    });
    let code = workflow_tool(Tool {
        name: "workflows.code.run",
        title: "Run a code step",
        description: "Runs a code step's function main(inputs, tools, secrets) in the customer code runtime, as the step's workflow, and meters it to the Wallet: one usage line per run. Only that workflow's principal runs it. The step is the one in `version` (the Enrollment's), else the live version's, else the draft's.",
        input: z::object([("workflowId", id()), ("stepId", key()), ("inputs", z::record(z::string(), z::unknown())), ("version", z::number().int().positive().optional())]),
        output: z::object([("outputs", z::record(z::string(), z::unknown()).nullable()), ("error", z::string().nullable()), ("cost", money().nullable()), ("printed", z::array(z::string()))]),
        tables: vec!["workflow_enrollments"],
        action_class: ActionClass::Irreversible,
        principals: vec![PrincipalKind::Workflow],
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        spends: Some(Spends {
            estimate: Arc::new(|_input: &Value, _price| CostEstimate { amount_micros: 0, currency: "USD".to_owned(), description: "A code step run, metered by processor time and wall time".to_owned() }),
            reserve: None,
            when_refused: None,
            named: None,
        }),
        examples: vec![json!({ "workflowId": EXAMPLE_ID, "stepId": "code1", "inputs": { "n": 21 } })],
        handler: handler(code_run),
        ..Tool::default()
    });
    let app_steps_tool = workflow_tool(Tool {
        name: "apps.workflow-steps.register",
        title: "Register an App's workflow steps",
        description: "An App registers its own triggers and actions for workflows, or reports one of its trigger events for a Record.",
        input: z::object([
            ("triggers", z::array(z::object([("key", z::string()), ("name", z::string()), ("facts", z::array(z::string()))])).default(json!([]))),
            ("actions", z::array(z::object([("key", z::string()), ("name", z::string()), ("url", z::string().url()), ("fields", z::array(z::string()))])).default(json!([]))),
            ("event", z::object([("key", z::string()), ("recordId", id()), ("facts", z::record(z::string(), z::unknown()))]).optional()),
        ]),
        output: z::object([("appId", id()), ("triggers", z::array(z::string())), ("actions", z::array(z::string())), ("enrolled", z::array(id())), ("signingSecret", z::string().optional())]),
        shown_once: vec!["signingSecret"],
        tables: vec!["workflow_app_steps"],
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::App],
        includes: vec!["settings.get"],
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "triggers": [{ "key": "signup", "name": "New signup", "facts": ["plan"] }] })],
        handler: handler(app_steps),
        ..Tool::default()
    });
    let app_steps_list_tool = workflow_tool(Tool {
        name: "workflows.app-steps.list",
        title: "List Apps' workflow triggers and actions",
        description: "The triggers and actions each App installed in this Sub-account registered for workflows (the builder's Apps tab): each App's id and name, its triggers (key, name and the facts they hand a workflow) and its actions (key, name and the fields they take). An App step names the App's id and the action's key.",
        input: z::object([]),
        output: z::object([(
            "apps",
            z::array(z::object([
                ("appId", z::string()),
                ("name", z::string()),
                ("triggers", z::array(z::object([("key", z::string()), ("name", z::string()), ("facts", z::array(z::string()))]))),
                ("actions", z::array(z::object([("key", z::string()), ("name", z::string()), ("fields", z::array(z::string()))]))),
            ])),
        )]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        includes: vec!["apps.list"],
        examples: vec![json!({})],
        handler: handler(app_steps_list),
        ..Tool::default()
    });
    let approval_request_tool = workflow_tool(Tool {
        name: "workflows.approvals.request",
        title: "File an approval step's request",
        description: "Files an approval step's request to its named approvers, for the Enrollment that reached it. Only that workflow's principal files it.",
        input: z::object([("enrollmentId", id()), ("stepId", key())]),
        output: approval_request(),
        tables: vec!["workflow_approval_requests"],
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::Workflow],
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "enrollmentId": EXAMPLE_ID, "stepId": "approve1" })],
        handler: handler(approval_request_file),
        ..Tool::default()
    });
    let approval_decide_tool = workflow_tool(Tool {
        name: "workflows.approvals.decide",
        title: "Approve or reject an approval step",
        description: "A named approver approves or rejects an approval step's request, with an optional comment the workflow's later steps can read. Assistants can never decide one.",
        input: z::object([("id", id()), ("decision", z::enumeration(&["approve", "reject"])), ("comment", z::string().optional()), ("seen", z::string().optional().describe("The request's seen, from workflows.approvals.list: the answer is refused when what it asks has changed since."))]),
        calls: Some(Calls::Only(SUBJECT_READS.clone())),
        output: approval_request(),
        tables: vec!["workflow_approval_requests"],
        action_class: ActionClass::Irreversible,
        principals: vec![PrincipalKind::User],
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "id": EXAMPLE_ID, "decision": "approve" })],
        handler: handler(approval_decide),
        ..Tool::default()
    });
    let windows_get_tool = workflow_tool(Tool {
        name: "workflows.send-windows.get",
        title: "Read send windows",
        description: "The recipient-local hours each Purpose sends in and its messages a day per Contact, and whether the Account locked them.",
        input: z::object([]),
        output: z::object([("windows", z::array(send_window()))]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(windows_get),
        ..Tool::default()
    });
    let windows_update_tool = workflow_tool(Tool {
        name: "workflows.send-windows.update",
        title: "Set a send window",
        description: "Sets the hours a Purpose's messages send in (recipient-local) and a cap per Contact a day. At Account scope it sets the Account's and may lock it so Sub-accounts cannot change it.",
        input: z::object([
            ("purpose", purpose()),
            ("window", z::object([("opens", local_time()), ("closes", local_time())]).nullable().optional()),
            ("capPerDay", z::number().int().positive().nullable().optional()),
            ("lock", z::boolean().optional()),
        ]),
        output: z::object([("windows", z::array(send_window()))]),
        scope: ToolScope::Either,
        tables: vec!["workflow_send_windows"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::ManageSettings },
        examples: vec![json!({ "purpose": "marketing", "window": { "opens": "09:00", "closes": "20:00" } })],
        handler: handler(windows_update),
        ..Tool::default()
    });
    vec![
        triggers,
        steps,
        recipes,
        tools,
        map,
        usage,
        rotate_tool,
        credentials,
        credentials_list_tool,
        code,
        app_steps_tool,
        app_steps_list_tool,
        approval_request_tool,
        approval_decide_tool,
        windows_get_tool,
        windows_update_tool,
    ]
}
