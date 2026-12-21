// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit, Mac};
use madops_base::runtime::operations::operation_token;
use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, CallResult, Ctx, NestedCallOptions, OutsideAgain, OutsideOptions, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, NeedsPerson};
use madops_base::front::start::whatwg_url;
use madops_base::ids::new_id;
use madops_base::js::{date_parse, encode_uri_component, truthy};
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::{NamedBy, named_ids, reader_as, secrets};
use madops_base::record::Place;
use madops_base::record::access::{user_in_sub_account, user_sees_record, workflow_sees};
use madops_base::record::filter::{FilterEnvOptions, QueryOptions, Reader, Sort, filter_env, query_records};
use madops_base::record::hooks::can_see;
use madops_base::record::kinds::kind_spec;
use madops_base::record::merge::MergeSpot;
use madops_base::record::merge_fields::{MergeLookup, contact_merge_value, contact_phone_country, contact_phone_field, custom_value_field, custom_values_for, phone_at};
use madops_base::record::state::{find_records, take_records, trashed_among};
use madops_base::record::util::{EXAMPLE_ID, derived_id, place_of as tenant_place};
use madops_base::record::visitor_fields::{visitor_fields_of, visitor_merge_field};
use madops_base::seams::code_runtime::{AskPerson, FetchRequest, Reach, reach_out};
use madops_base::seams::engine::{
    DEFAULT_SEND_TIMEOUT_MS, DispatchStateKind, EventAt, HOOK_EVENT, HOOK_TOOL, LISTENER_EVENT, RECORDS_CHANGED, STEP_CONTROL, ScheduledEventInput, SendStepNote, WORKFLOW_CONTACT_COPY, dispatch_state,
    hold_enrollments, note_send_step, schedule_event, step_control, trigger_listeners,
};
use madops_base::seams::code_runtime::SEND_LIMIT_CHECK;
use madops_base::tenant::{INTERNAL_AGENTS, Principal, PrincipalKind};
use madops_base::tool::{ActionClass, Calls, CopyRule, CostEstimate, Permission, RoleAction, SensitiveKind, Spends, Tool, ToolScope, UndoRule, handler};
use madops_base::z::{self, js_trim, number_string};
use serde_json::{Map, Value, json};
use sha2::Sha256;

use crate::catalogue::{SENDING_KINDS, TRIGGER_BY_KIND, fact_path_of, tools_of_step};
use crate::code::{CodeOptions, CodeStepError, run_code_step};
use crate::contracts::recorded_contracts;
use crate::definition::{conditions, merge_fields, render, render_deep, steps_of, triggers_of};
use crate::enrollments::{EnrollmentRow, enrollments_here, log_entry, merge_fields_hidden_from, step_runs_on, take_enrollment, with_sight};
use crate::js::{Obj, num_value, text};
use crate::listen::{Firing, ListenedEvent, firings_of, options_hold};
use crate::program::{
    HELD, Pinned, PinnedOf, SEND_BRANCH, STEP_APPROVAL_TOOL, STEP_TOOL, check_id, loop_bodies, pays_wallet, sent_id, timer_id, wait_seconds, waits_days, waits_for_send, waits_in_place, window_id,
    windowed_step,
};
use crate::publishing::{lacked_right, no_owner_key, right_words, stopped_key};
use crate::running::{RecordOf, Skipped, StartInput, facts_of, start_enrollment};
use crate::schemas::{id, instant, key, log_entry as log_entry_schema, log_outcome, test_step_result};
use crate::sight::{Judge, Need, facts_as_seen, is_withheld, needs_json, needs_of};
use crate::store::{Scope, db_of, invalid, not_found, parse_definition_value, scope_of, version_of, workflow_or_404};
use crate::timed::{ZONE_READ, place_zone_of, replan_dates, replan_stale, timed_now};
use crate::tools::acting::{Done, Refused, WalletRefused, act, ask_person, data_of, find_create, plain, wallet_wait};
use crate::tools::ai_step::{ai_step, untrusted_of};
use crate::tools::common::{APP_ACTION_SIGNING, MODULE, catalogue, network, workflow_tool};
use crate::tools::failures::notice_failure;
use crate::tools::inbound::HOOK_RECEIVE;
use crate::tools::plans::{MESSAGE_SKIPS, NO_OWNER, Plan, PlanRow, Planning, SENDING_TOOLS, kept_of, not_acted, not_sent_of, one_or_all, opportunities_of, plan_of, step_contact, targets_of};
use crate::tools::steps::{
    StepRun, Untrusted, Values, approval, channel_window, comment_reply, days_later, drip, formatter, goal, holds_on, if_else, interactive, late_send, loop_, other_workflows, router, split, wait_for,
    waiting_at, webhook, window_zone,
};
use crate::tools::wake::{ERASED_EVENT, ERASURE_READ, ab_test_goals, end_closed_runs, end_erased, end_on_replies, menu_fallback, menu_visit, really_erased, scrub_erased, wake_condition_waits, wake_post_approvals, wake_waiting};
use crate::tools::windows::{in_words, window_shut, window_wait};
use crate::trash::trashed_reason;

type Boxed<'a, T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'a>>;

const NOT_COPIED: &str = "It acts on Enrollments, which are never copied.";

const WEBSITE_EVENT: &str = "sites.tracking.event";
const WEBSITE_EVENT_READ: &str = "sites.tracking.events.get";

pub const TEST_STEP_TOOL: &str = "workflows.test.steps.run";

pub const TRIGGER_TRIED: &str = "workflows.trigger.tried";

const WAITS_ON_LIVE: [&str; 3] = ["approval", "drip", "workflow"];

const RUNAWAY_STEPS: usize = 500;

const GRANT_DELETES: i64 = 100;

const READS_RECORD: [&str; 16] = ["notify", "task", "manual-action", "assign", "opportunity", "goal", "wait", "update", "charge", "send", "find-create", "invoice", "if-else", "call", "ai-call", "log-call"];

const DECIDES: [&str; 7] = ["loop", "formatter", "if-else", "router", "split", "ab-test", "goto"];

const MOST_AT_ONCE: usize = 5_000;

const CHARGE_SETTLE_MS: i64 = 3 * 86_400_000;

const CALL_OUTCOME_MS: i64 = 2 * 3_600_000;

const APP_ACTION_TIMEOUT_MS: u64 = 10_000;
const APP_ACTION_ANSWER_BYTES: usize = 1024 * 1024;

const SEND_WAIT_MS: f64 = 10.0 * 60_000.0;
const SEND_ANSWER_S: f64 = DEFAULT_SEND_TIMEOUT_MS as f64 / 1000.0;
const SEND_SOON_MS: f64 = 30_000.0;

const PINNED_MOST: usize = 2_000;

#[derive(Clone, Debug, Default)]
pub struct FiredEvent {
    pub event_id: String,
    pub type_: String,
    pub record_kind: Option<String>,
    pub record_id: Option<String>,
    pub occurred_at: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Enrolled {
    pub workflow_id: String,
    pub trigger_id: String,
    pub record_id: Option<String>,
    pub enrollment_id: String,
}

impl Enrolled {
    pub fn to_json(&self) -> Value {
        json!({ "workflowId": self.workflow_id, "triggerId": self.trigger_id, "recordId": self.record_id, "enrollmentId": self.enrollment_id })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Listener {
    pub id: String,
    pub live_version: i64,
    pub definition: Value,
}

impl Listener {
    pub fn from_row(row: &madops_base::db::Row) -> Listener {
        Listener { id: row.string("id"), live_version: row.i64("live_version").unwrap_or(0), definition: row.value("definition") }
    }
}

fn s<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn kind_of(step: &Value) -> &str {
    s(step, "kind").unwrap_or("")
}

fn id_of(step: &Value) -> &str {
    s(step, "id").unwrap_or("")
}

fn is_disabled(step: &Value) -> bool {
    step.get("disabled").is_some_and(truthy)
}

fn next_of(step: &Value) -> Option<&str> {
    s(step, "next")
}

fn branches_of(step: &Value) -> Vec<Value> {
    step.get("branches").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn has_branches(step: &Value) -> bool {
    step.get("branches").and_then(Value::as_array).is_some_and(|b| !b.is_empty())
}

fn units(text: &str, most: usize) -> String {
    let taken: Vec<u16> = text.encode_utf16().take(most).collect();
    String::from_utf16_lossy(&taken)
}

fn object(pairs: Vec<(&str, Value)>) -> Value {
    let mut out = Map::new();
    for (k, v) in pairs {
        out.insert(k.to_owned(), v);
    }
    Value::Object(out)
}

fn with_key(value: Value, key: &str, set: Value) -> Value {
    let mut out = value.as_object().cloned().unwrap_or_default();
    out.insert(key.to_owned(), set);
    Value::Object(out)
}

fn opt(value: &Option<String>) -> Value {
    value.as_ref().map_or(Value::Null, |v| Value::String(v.clone()))
}

fn own_at(at: Option<&Value>, part: &str) -> Option<Value> {
    match at? {
        Value::Object(map) => map.get(part).cloned(),
        Value::Array(list) => {
            if part == "length" {
                return Some(json!(list.len()));
            }
            let index: usize = part.parse().ok()?;
            if index.to_string() != part {
                return None;
            }
            list.get(index).cloned()
        }
        _ => None,
    }
}

fn own_path(start: Option<&Value>, parts: &[&str]) -> Option<Value> {
    let mut at = start.cloned();
    for part in parts {
        at = own_at(at.as_ref(), part);
    }
    at
}

fn step_of<'a>(definition: &'a Value, step_id: &str) -> Option<&'a Value> {
    definition.get("steps").and_then(Value::as_array)?.iter().find(|s| s.get("id").and_then(Value::as_str) == Some(step_id))
}

async fn website_event_of(ctx: &Ctx, event: ListenedEvent) -> Result<Option<ListenedEvent>, Error> {
    if event.type_ != WEBSITE_EVENT {
        return Ok(Some(event));
    }
    let Some(Value::String(id)) = event.data.get("trackedEventId").cloned() else { return Ok(None) };
    let row = match ctx.tools().call(WEBSITE_EVENT_READ, json!({ "id": id })).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => {
            if error.code == ErrorCode::NotFound {
                return Ok(None);
            }
            return Err(Error::Tool(error));
        }
    };
    let contact_id = row.get("contactId").and_then(Value::as_str);
    let wanted = match &event.record_id {
        Some(record_id) => Some(Value::String(record_id.clone())),
        None => event.data.get("contactId").cloned(),
    };
    if contact_id.is_none() || wanted.as_ref() != row.get("contactId") {
        return Ok(None);
    }
    let mut data = event.data.clone();
    data.insert("name".into(), row.get("name").cloned().unwrap_or(Value::Null));
    data.insert("url".into(), row.get("url").cloned().unwrap_or(Value::Null));
    data.insert("path".into(), row.get("path").cloned().unwrap_or(Value::Null));
    data.insert("host".into(), row.get("host").cloned().unwrap_or(Value::Null));
    data.insert("properties".into(), match row.get("properties") {
        None | Some(Value::Null) => json!({}),
        Some(p) => p.clone(),
    });
    data.insert("verified".into(), row.get("verified").cloned().unwrap_or(Value::Null));
    Ok(Some(ListenedEvent { data, ..event }))
}

async fn hand_to_listeners(ctx: &Ctx, event_id: &str, type_: &str, firings: &[Firing]) -> Result<(), Error> {
    if firings.is_empty() {
        return Ok(());
    }
    let db = db_of(ctx)?;
    let place = Place { sub_account_id: ctx.tenant.sub_account_id.clone().unwrap_or_default(), account_id: ctx.tenant.account_id.clone() };
    for listener in trigger_listeners(db, type_).await? {
        let sight = Sight { ctx: ctx.clone(), place: place.clone(), read: SightRead::As(listener.seen_as.as_ref().map(|seen| (seen.principal.clone(), seen.tool.clone()))), reader: Mutex::new(None) };
        for (n, trigger) in listener.triggers.iter().enumerate() {
            for fired in firings {
                if fired.kind != trigger.kind {
                    continue;
                }
                let firing = sight.seen(fired).await?;
                if !options_hold(&trigger.options, &firing) {
                    continue;
                }
                let mut data = listener.data.clone().unwrap_or_default();
                data.insert("trigger".into(), json!(trigger.kind));
                data.insert("options".into(), Value::Object(trigger.options.clone()));
                data.insert("facts".into(), Value::Object(firing.facts.clone()));
                let now = ctx.now();
                schedule_event(
                    db,
                    &ScheduledEventInput {
                        key: format!("{}@{event_id}:{n}:{}", listener.key, firing.record_id.clone().unwrap_or_default()),
                        kind: LISTENER_EVENT.to_owned(),
                        record_kind: firing.record_kind.clone(),
                        record_id: firing.record_id.clone(),
                        data: Some(data),
                        at: EventAt::Ms(now),
                        now: Some(now),
                        tool: Some(listener.tool.clone()),
                    },
                )
                .await?;
            }
        }
    }
    Ok(())
}

enum SightRead {
    Workflow(String),
    As(Option<(Principal, String)>),
}

pub struct Sight {
    ctx: Ctx,
    place: Place,
    read: SightRead,
    reader: Mutex<Option<Option<Ctx>>>,
}

pub fn workflow_sight(ctx: &Ctx, place: &Place, workflow_id: &str) -> Sight {
    Sight { ctx: ctx.clone(), place: place.clone(), read: SightRead::Workflow(workflow_id.to_owned()), reader: Mutex::new(None) }
}

impl Sight {
    pub async fn reader(&self) -> Result<Option<Ctx>, Error> {
        if let Some(held) = self.reader.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone() {
            return Ok(held);
        }
        let read = match &self.read {
            SightRead::Workflow(workflow_id) => reader_as(&self.ctx, Principal::new(PrincipalKind::Workflow, workflow_id.clone()), STEP_TOOL).await?,
            SightRead::As(None) => None,
            SightRead::As(Some((principal, tool))) => reader_as(&self.ctx, principal.clone(), tool).await?,
        };
        *self.reader.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(read.clone());
        Ok(read)
    }

    pub async fn seen(&self, firing: &Firing) -> Result<Firing, Error> {
        let needs = needs_of(&firing.kind, &firing.facts, firing.values.as_ref());
        if needs.is_empty() {
            return Ok(firing.clone());
        }
        let reader = self.reader().await?;
        let judge = reader.as_ref().map(|r| Judge::new(r, self.place.clone(), BTreeMap::new()));
        let shown = facts_as_seen(&firing.facts, &needs, firing.record_kind.as_deref(), judge.as_ref()).await?;
        let mut out = Firing { facts: shown.facts, needs: Some(needs), ..firing.clone() };
        if !shown.withheld.is_empty() {
            let mut withheld = firing.withheld.clone().unwrap_or_default();
            withheld.extend(shown.withheld);
            out.withheld = Some(withheld);
        }
        Ok(out)
    }
}

async fn filter_holds(sight: &Sight, filter: Option<&Value>, firing: &Firing) -> Result<bool, Error> {
    let Some(filter) = filter.filter(|f| !f.is_null()) else { return Ok(true) };
    let on_facts = conditions(filter).iter().any(|c| fact_path_of(&firing.kind, &c.field).is_some());
    if on_facts { node_holds(sight, filter, firing).await } else { record_holds(sight.reader().await?.as_ref(), filter, firing).await }
}

fn node_holds<'a>(sight: &'a Sight, node: &'a Value, firing: &'a Firing) -> Boxed<'a, bool> {
    Box::pin(async move {
        if let Some(all) = node.get("all").and_then(Value::as_array) {
            for part in all {
                if !node_holds(sight, part, firing).await? {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
        if let Some(any) = node.get("any").and_then(Value::as_array) {
            for part in any {
                if node_holds(sight, part, firing).await? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        let Some(leaf) = conditions(node).into_iter().next() else { return Ok(false) };
        let Some(fact) = fact_path_of(&firing.kind, &leaf.field) else {
            let leaf_value = json!({ "field": leaf.field, "op": leaf.op, "value": leaf.value });
            return record_holds(sight.reader().await?.as_ref(), &leaf_value, firing).await;
        };
        if is_withheld(firing.withheld.as_deref().unwrap_or(&[]), &fact) {
            return Ok(false);
        }
        let mut value = Some(Value::Object(firing.facts.clone()));
        for part in fact.split('.') {
            value = match value {
                Some(Value::Object(map)) => map.get(part).cloned(),
                Some(Value::Array(list)) => own_at(Some(&Value::Array(list)), part),
                _ => None,
            };
        }
        Ok(holds_on(value.as_ref(), &leaf.op, leaf.value.as_ref()))
    })
}

async fn record_holds(reader: Option<&Ctx>, filter: &Value, firing: &Firing) -> Result<bool, Error> {
    let (Some(reader), Some(record_kind), Some(record_id)) = (reader, &firing.record_kind, &firing.record_id) else { return Ok(false) };
    let tried: Result<bool, Error> = async {
        let db = db_of(reader)?;
        let place = Place { sub_account_id: reader.tenant.sub_account_id.clone().unwrap_or_default(), account_id: reader.tenant.account_id.clone() };
        let env = filter_env(db, &place, record_kind, Reader::Context(reader), FilterEnvOptions::default()).await?;
        let options = QueryOptions { filter: Some(filter), ids: Some(vec![record_id.clone()]), limit: Some(1), ..QueryOptions::default() };
        let found = query_records(db, &env, &reader.visibility, &options).await?;
        Ok(found.broken.is_empty() && found.ids.contains(record_id))
    }
    .await;
    Ok(tried.unwrap_or(false))
}

fn right_json(lost: &(String, RoleAction)) -> Value {
    json!({ "module": lost.0, "action": lost.1.as_str() })
}

async fn raise_stopped(ctx: &Ctx, row: &EnrollmentRow, step: &Value, reason: Option<&str>, setup: bool) -> Result<(), Error> {
    let lost = lacked_right(ctx, &Scope { account_id: row.account_id.clone(), sub_account_id: Some(row.sub_account_id.clone()) }, step, true).await?;
    if lost.is_none() && !setup {
        return Ok(());
    }
    let db = db_of(ctx)?;
    let at = [Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&row.workflow_id), Param::from(id_of(step))];
    let added = db.execute("INSERT INTO workflow_attention (sub_account_id, account_id, workflow_id, step_id) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING", &at).await?;
    let opened = if added == 0 {
        db.execute("UPDATE workflow_attention SET step_id = $4 WHERE sub_account_id = $1 AND account_id = $2 AND workflow_id = $3 AND step_id IS NULL", &at).await?
    } else {
        added
    };
    if opened == 0 {
        return Ok(());
    }
    let name = row.workflow_name.clone().unwrap_or_else(|| "A workflow".to_owned());
    let attention_key = stopped_key(&row.workflow_id);
    let about = json!({ "kind": "workflow", "id": row.workflow_id });
    let attention = match &lost {
        Some(lost) => {
            let words = right_words(&lost.0, lost.1);
            let first = reason.unwrap_or_default();
            json!({
                "key": attention_key,
                "kind": "workflow-right-lost",
                "title": format!("Republish {name}: its steps that need the right to {words} are skipped"),
                "detail": first,
                "about": about,
                "fix": { "label": format!("Republish {name}"), "tool": "workflows.publish", "input": { "id": row.workflow_id }, "url": null },
                "right": { "module": MODULE, "action": "publish" },
            })
        }
        None => json!({
            "key": attention_key,
            "kind": "workflow-step-stopped",
            "title": format!("{name} has a step that cannot run: {}", reason.unwrap_or("its setup changed")),
            "detail": format!("{} Every Record that reaches it stops there until this is fixed.", reason.unwrap_or("Something the step uses is no longer set up.")),
            "about": about,
            "fix": { "label": format!("Open {name}"), "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), &format!("automation/workflows/{}", row.workflow_id)) },
            "right": { "module": MODULE, "action": "edit" },
        }),
    };
    let mut data = Map::new();
    data.insert("workflowId".into(), json!(row.workflow_id));
    data.insert("stepId".into(), json!(id_of(step)));
    if let Some(lost) = &lost {
        data.insert("right".into(), right_json(lost));
    }
    data.insert("attention".into(), attention);
    ctx.activity.event(BusinessEventInput::new(if lost.is_some() { "workflows.step.right-lost" } else { "workflows.step.stopped" }, data));
    Ok(())
}

async fn raise_no_owner(ctx: &Ctx, row: &EnrollmentRow, step: &Value) -> Result<(), Error> {
    if row.test {
        return Ok(());
    }
    let step_id = id_of(step);
    let db = db_of(ctx)?;
    db.query("SELECT pg_advisory_xact_lock(hashtext($1))", &[Param::from(format!("workflows.no-owner:{}:{}:{step_id}", row.workflow_id, row.version))]).await?;
    let told = db
        .query(
            "SELECT 1 FROM workflow_enrollments WHERE sub_account_id = $1 AND account_id = $2 AND workflow_id = $3 AND version = $4::int AND NOT test
        AND log @> jsonb_build_array(jsonb_build_object('stepId', $5::text, 'outcome', 'skipped', 'reason', $6::text)) LIMIT 1",
            &[
                Param::from(&row.sub_account_id),
                Param::from(&row.account_id),
                Param::from(&row.workflow_id),
                Param::from(row.version.to_string()),
                Param::from(step_id),
                Param::from(NO_OWNER),
            ],
        )
        .await?;
    if !told.is_empty() {
        return Ok(());
    }
    let live = db
        .query(
            "SELECT w.live_version IS NOT NULL AS live, (SELECT s FROM jsonb_array_elements(coalesce(v.definition -> 'steps', '[]')) s WHERE s ->> 'id' = $3 LIMIT 1) AS step
       FROM workflows w LEFT JOIN workflow_versions v ON v.account_id = w.account_id AND v.workflow_id = w.id AND v.number = w.live_version
      WHERE w.account_id = $1 AND w.id = $2",
            &[Param::from(&row.account_id), Param::from(&row.workflow_id), Param::from(step_id)],
        )
        .await?;
    if let Some(found) = live.first().filter(|r| r.bool("live") == Some(true)) {
        let now = found.value("step");
        if s(&now, "assignee") != Some("owner") || s(&now, "otherwise").is_some_and(|u| !u.is_empty()) {
            return Ok(());
        }
    }
    let name = row.workflow_name.clone().unwrap_or_else(|| "A workflow".to_owned());
    let step_name = s(step, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Add task");
    let one = match row.record_kind.as_deref() {
        None | Some("contact") => "Contact",
        Some("company") => "Company",
        Some("opportunity") => "Opportunity",
        Some(_) => "Record",
    };
    let page = format!("automation/workflows/{}?step={}", row.workflow_id, encode_uri_component(step_id));
    let attention = json!({
        "key": no_owner_key(&row.workflow_id),
        "kind": "workflow-task-no-owner",
        "title": format!("{name}: \"{step_name}\" was skipped for a {one} with no owner"),
        "detail": format!("Choose who gets the Task when there is no owner, then publish {name} again."),
        "about": { "kind": "workflow", "id": row.workflow_id },
        "fix": { "label": "Choose who gets the Task", "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), &page) },
        "right": { "module": MODULE, "action": "edit" },
    });
    let mut data = Map::new();
    data.insert("workflowId".into(), json!(row.workflow_id));
    data.insert("stepId".into(), json!(step_id));
    data.insert("attention".into(), attention);
    ctx.activity.event(BusinessEventInput::new("workflows.step.no-owner", data));
    Ok(())
}

async fn clear_stopped(ctx: &Ctx, row: &EnrollmentRow, step: &Value) -> Result<(), Error> {
    let cleared = db_of(ctx)?
        .execute(
            "UPDATE workflow_attention SET step_id = NULL WHERE sub_account_id = $1 AND account_id = $2 AND workflow_id = $3 AND step_id = $4",
            &[Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&row.workflow_id), Param::from(id_of(step))],
        )
        .await?;
    if cleared == 0 {
        return Ok(());
    }
    let data = json!({ "workflowId": row.workflow_id, "stepId": id_of(step), "attentionResolved": stopped_key(&row.workflow_id) });
    ctx.activity.event(BusinessEventInput::new("workflows.step.recovered", data.as_object().cloned().unwrap_or_default()));
    Ok(())
}

fn pinned_by(db: &Db) -> PinnedOf {
    let db = db.clone();
    Arc::new(move |row: EnrollmentRow| {
        let db = db.clone();
        Box::pin(async move { pinned_of(&db, &row).await })
    })
}

fn listened_event(input: &Value) -> ListenedEvent {
    ListenedEvent {
        event_id: s(input, "eventId").unwrap_or("").to_owned(),
        type_: s(input, "type").unwrap_or("").to_owned(),
        record_kind: s(input, "recordKind").map(str::to_owned),
        record_id: s(input, "recordId").map(str::to_owned),
        data: input.get("data").and_then(Value::as_object).cloned().unwrap_or_default(),
        activity_id: s(input, "activityId").map(str::to_owned),
        occurred_at: s(input, "occurredAt").unwrap_or("").to_owned(),
    }
}

fn fired_event(input: &Value) -> FiredEvent {
    FiredEvent {
        event_id: s(input, "eventId").unwrap_or("").to_owned(),
        type_: s(input, "type").unwrap_or("").to_owned(),
        record_kind: s(input, "recordKind").map(str::to_owned),
        record_id: s(input, "recordId").map(str::to_owned),
        occurred_at: s(input, "occurredAt").map(str::to_owned),
    }
}

fn enrolled_out(enrolled: &[Enrolled]) -> Value {
    json!({ "enrolled": enrolled.iter().map(Enrolled::to_json).collect::<Vec<_>>() })
}

async fn fire(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let fired = fired_event(&input);
    if fired.type_ == ERASED_EVENT
        && let Some(record_id) = &fired.record_id
    {
        if !really_erased(&ctx, record_id).await? {
            return Ok(kept(&ctx, json!({ "enrolled": [] })));
        }
        scrub_erased(&ctx, record_id).await?;
        end_erased(&ctx, record_id).await?;
        let out = json!({ "enrolled": [] });
        return Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) });
    }
    replan_timed(&ctx, &fired).await?;
    let event = website_event_of(&ctx, listened_event(&input)).await?;
    let db = db_of(&ctx)?.clone();
    let firings = match &event {
        None => Vec::new(),
        Some(event) => firings_of(&db, event).await?,
    };
    let enrolled = enrol_firings(&ctx, &fired, &firings).await?;
    hand_to_listeners(&ctx, &fired.event_id, &fired.type_, &firings).await?;
    let pinned = pinned_by(&db);
    wake_waiting(&ctx, &firings, &pinned).await?;
    wake_post_approvals(&ctx, &firings, &pinned).await?;
    if fired.type_ == RECORDS_CHANGED
        && let Some(record_id) = &fired.record_id
    {
        wake_condition_waits(&ctx, record_id, &pinned).await?;
    }
    let ended_tests = ab_test_goals(&ctx, &firings, &pinned).await?;
    let ended_runs = end_closed_runs(&ctx, &firings, &pinned).await? + end_on_replies(&ctx, &firings, &pinned).await?;
    Ok(if enrolled.is_empty() && ended_tests == 0 && ended_runs == 0 && !ctx.activity.recorded() { kept(&ctx, json!({ "enrolled": [] })) } else { enrolled_out(&enrolled) })
}

async fn hold_trashed_record(db: &Db, row: &EnrollmentRow) -> Result<bool, Error> {
    let Some(record_id) = row.record_id.as_ref().filter(|id| !id.is_empty()) else { return Ok(false) };
    if row.test {
        return Ok(false);
    }
    let place = Place { sub_account_id: row.sub_account_id.clone(), account_id: row.account_id.clone() };
    if !trashed_among(db, &place, std::slice::from_ref(record_id)).await?.contains(record_id) {
        return Ok(false);
    }
    hold_enrollments(db, std::slice::from_ref(&row.id)).await?;
    Ok(true)
}

fn held_reason(row: &EnrollmentRow) -> String {
    let reason = trashed_reason(row.record_kind.as_deref());
    let reason = match reason.strip_prefix("Its") {
        Some(rest) => format!("its{rest}"),
        None => reason,
    };
    format!("Held, as {reason}")
}

fn runaway_reason() -> String {
    format!("Stopped after {RUNAWAY_STEPS} steps without a wait: the workflow goes round without waiting, so the Enrollment ended.")
}

fn after_wait(ctx: &Ctx, row: &EnrollmentRow, log: &mut Vec<Value>, step_id: Option<&str>) {
    if row.waiting_on.get("kind").and_then(Value::as_str) == Some("wait")
        && let Some(current) = &row.current_step_id
        && Some(current.as_str()) != step_id
    {
        log.push(log_entry(ctx.now(), Some(current), "done", Some("The wait is over."), Obj::new()));
    }
}

async fn copy_contact(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let enrollment_id = s(&input, "enrollmentId").unwrap_or("").to_owned();
    let step_id = s(&input, "stepId").unwrap_or("").to_owned();
    let to_sub = s(&input, "toSubAccountId").unwrap_or("").to_owned();
    let Some(permit) = ctx.tenant.workflow_contact_copy.clone().filter(|p| p.enrollment_id == enrollment_id && p.step_id == step_id && p.destination_business_id == to_sub) else {
        return Err(not_found().into());
    };
    let db = db_of(&ctx)?;
    let row = take_enrollment(db, &ctx.tenant.account_id, &enrollment_id, |_seen| async { Ok(false) }, Some(&permit.source_business_id)).await?;
    let Some(row) = row.filter(|r| r.workflow_id == ctx.tenant.principal.id && r.sub_account_id == permit.source_business_id) else { return Err(not_found().into()) };
    let pinned = pinned_of(db, &row).await?;
    let step = step_of(&pinned.definition, &step_id).cloned();
    let Some(step) = step.filter(|step| pinned.sub_account_id.is_none() && kind_of(step) == "copy-contact" && !is_disabled(step) && s(step, "toSubAccountId") == Some(to_sub.as_str())) else {
        return Err(not_found().into());
    };
    let respond = |outcome: &str, output: Value, reason: Option<&str>| -> Value {
        let mut out = Map::new();
        out.insert("enrollmentId".into(), json!(row.id));
        out.insert("stepId".into(), json!(id_of(&step)));
        out.insert("outcome".into(), json!(outcome));
        out.insert("output".into(), output);
        if let Some(reason) = reason.filter(|r| !r.is_empty()) {
            out.insert(STEP_CONTROL.into(), json!({ "skipped": { "reason": reason } }));
        }
        Value::Object(out)
    };
    if row.status != "active" {
        return Ok(kept(&ctx, respond("skipped", Value::Null, Some("The Enrollment has ended."))));
    }
    let mut log = row.log.clone();
    after_wait(&ctx, &row, &mut log, Some(id_of(&step)));
    if hold_trashed_record(db, &row).await? {
        let reason = held_reason(&row);
        let out = with_key(respond("skipped", Value::Null, Some(&reason)), STEP_CONTROL, json!({ "goto": id_of(&step), "skipped": { "reason": reason } }));
        return Ok(kept(&ctx, out));
    }
    if steps_since_wait(&log) >= RUNAWAY_STEPS {
        let reason = runaway_reason();
        raise_stopped(&ctx, &row, &step, Some(&reason), true).await?;
        log.push(log_entry(ctx.now(), Some(id_of(&step)), "stopped", Some(&reason), Obj::new()));
        let out = object(vec![("enrollmentId", json!(row.id)), ("stepId", json!(id_of(&step))), ("outcome", json!("stopped")), ("output", Value::Null), (STEP_CONTROL, json!({ "end": true }))]);
        return save(&ctx, &row, log, None, Value::Null, out, Some(&reason)).await;
    }
    let mut reason: Option<String> = None;
    let mut output = Value::Null;
    if ctx.tenant.sub_account_id.is_some() || ctx.tenant.principal.on_behalf_of.as_deref().is_none_or(str::is_empty) {
        reason = Some("The publisher no longer reaches the originating business.".to_owned());
    } else if row.record_kind.as_deref() != Some("contact") || row.record_id.as_deref().is_none_or(str::is_empty) {
        reason = Some("This step needs an enrolled Contact.".to_owned());
    } else if Some(row.sub_account_id.as_str()) == s(&step, "toSubAccountId") {
        reason = Some("The Contact is already in the destination business.".to_owned());
    } else {
        let result = ctx
            .tools()
            .call_with(
                "contacts.copy",
                json!({ "id": row.record_id, "fromSubAccountId": row.sub_account_id, "toSubAccountId": s(&step, "toSubAccountId") }),
                NestedCallOptions { as_own_action: true, ..NestedCallOptions::default() },
            )
            .await?;
        match &result {
            CallResult::Err(error) if [ErrorCode::Forbidden, ErrorCode::NotFound, ErrorCode::InvalidInput].contains(&error.code) => reason = Some(error.message.clone()),
            _ => output = data_of(result)?,
        }
    }
    let outcome = if reason.as_deref().is_some_and(|r| !r.is_empty()) { "skipped" } else { "done" };
    log.push(log_entry(ctx.now(), Some(id_of(&step)), outcome, reason.as_deref(), Obj::new()));
    let next = next_of(&step).map(str::to_owned).or_else(|| loop_bodies(&pinned.definition).get(id_of(&step)).cloned());
    let out = respond(outcome, if output.is_null() { Value::Null } else { json!({ "copied": true }) }, reason.as_deref());
    save(&ctx, &row, log, next, Value::Null, out, None).await
}

fn step_writes(step: &Value, tools: &[Arc<Tool>]) -> bool {
    if kind_of(step) == "formatter" {
        return step.get("writeTo").is_some();
    }
    let names: Vec<String> = if kind_of(step) == "tool" { vec![s(step, "tool").unwrap_or("").to_owned()] } else { tools_of_step(step).into_iter().map(str::to_owned).collect() };
    names.iter().any(|name| tools.iter().find(|t| t.name == name).map(|t| t.action_class) != Some(ActionClass::Read))
}

async fn take_run(ctx: &Ctx, db: &Db, enrollment_id: &str, step_id: Option<&str>, workflow_id: &str) -> Result<Option<EnrollmentRow>, Error> {
    take_enrollment(
        db,
        &ctx.tenant.account_id,
        enrollment_id,
        |seen: EnrollmentRow| async move {
            let step = match step_id {
                None => None,
                Some(step_id) => step_of(&pinned_of(db, &seen).await?.definition, step_id).cloned(),
            };
            if let Some(step) = &step
                && kind_of(step) == "affiliate"
                && s(step, "action") == Some("add")
                && !is_disabled(step)
                && seen.workflow_id == workflow_id
                && seen.status == "active"
                && seen.record_kind.as_deref() == Some("contact")
            {
                let held = ctx.tools().call("affiliate-programs.hold", json!({ "id": step.get("campaignId").cloned().unwrap_or(Value::Null) })).await?;
                if let CallResult::Err(error) = held
                    && error.code != ErrorCode::UnknownTool
                {
                    return Err(Error::Tool(error));
                }
            }
            Ok(step.is_some_and(|step| step_writes(&step, &catalogue())))
        },
        None,
    )
    .await
}

struct Reads {
    record: Obj,
    values: Values,
    custom: Arc<MergeLookup>,
    visitor: Untrusted,
    from_trigger: Untrusted,
    facts: Obj,
    reads: bool,
}

fn quick(step: &Value, reads: bool) -> bool {
    DECIDES.contains(&kind_of(step))
        && !is_disabled(step)
        && !(kind_of(step) == "formatter" && step.get("writeTo").is_some())
        && (reads || !reads_record(step))
        && !merge_fields(step).iter().any(|name| custom_value_field(name))
}

fn entry_extra(done: &Done, contracts: &Obj, kind: &str, printed: bool) -> Obj {
    let mut extra = Obj::new();
    extra.insert("branch".into(), opt(&done.branch));
    extra.insert("input".into(), done.input.clone());
    extra.insert("output".into(), done.output.clone());
    extra.insert("messageId".into(), opt(&done.message_id));
    extra.insert("contract".into(), contracts.get(kind).filter(|c| !c.is_null()).cloned().unwrap_or(json!(1)));
    if printed && let Some(lines) = &done.printed {
        extra.insert("printed".into(), json!(lines));
    }
    extra
}

fn truncate(log: &mut Vec<Value>, to: i64) {
    if to >= 0 && (to as usize) < log.len() {
        log.truncate(to as usize);
    }
}

async fn run(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?.clone();
    let workflow_id = ctx.tenant.principal.id.split('/').next().unwrap_or("").to_owned();
    let enrollment_id = s(&input, "enrollmentId").unwrap_or("").to_owned();
    let step_id: Option<String> = s(&input, "stepId").map(str::to_owned);
    let checking = input.get("check") == Some(&Value::Bool(true));
    let row = take_run(&ctx, &db, &enrollment_id, step_id.as_deref(), &workflow_id).await?;
    let Some(mut row) = row.filter(|r| r.workflow_id == workflow_id) else { return Err(not_found().into()) };
    if row.status != "active" {
        let out = object(vec![
            ("enrollmentId", json!(row.id)),
            ("stepId", json!(step_id)),
            ("outcome", json!("skipped")),
            ("output", Value::Null),
            (STEP_CONTROL, json!({ "skipped": { "reason": "The Enrollment has ended." } })),
        ]);
        return Ok(kept(&ctx, out));
    }
    run_held(&ctx, &db, &mut row, step_id.as_deref(), checking).await
}

impl StepRun {
    pub(super) async fn retake(&mut self, step_id: &str) -> Result<(), Error> {
        let db = db_of(&self.ctx)?;
        if self.held.as_ref().is_none_or(|held| held.is_on(db)) {
            return Ok(());
        }
        let fresh = take_run(&self.ctx, db, &self.row.id, Some(step_id), &self.row.workflow_id).await?;
        self.held = Some(step_runs_on(db, &self.row.id));
        if let Some(fresh) = fresh {
            self.row.record_id = fresh.record_id;
        }
        Ok(())
    }
}

async fn run_held(ctx: &Ctx, db: &Db, row: &mut EnrollmentRow, step_id: Option<&str>, checking: bool) -> Result<Value, Error> {
    let held = step_runs_on(db, &row.id);
    let pinned = pinned_of(db, row).await?;
    let definition = pinned.definition.clone();
    let contracts = pinned.contracts.clone();
    let mut log = row.log.clone();
    after_wait(ctx, row, &mut log, step_id);
    let step = step_id.and_then(|id| step_of(&definition, id)).cloned();
    let Some(step) = step else {
        let out = object(vec![("enrollmentId", json!(row.id)), ("stepId", json!(step_id)), ("outcome", json!("done")), ("output", Value::Null)]);
        return save(ctx, row, log, None, Value::Null, out, None).await;
    };
    let step_id = id_of(&step).to_owned();
    if !ctx.work_went_out() && hold_trashed_record(db, row).await? {
        let at = if checking {
            if waits_for_send(&step) { sent_id(&step_id) } else { check_id(&step_id) }
        } else {
            step_id.clone()
        };
        let out = object(vec![
            ("enrollmentId", json!(row.id)),
            ("stepId", json!(step_id)),
            ("outcome", json!("skipped")),
            ("output", Value::Null),
            (STEP_CONTROL, json!({ "goto": at, "skipped": { "reason": held_reason(row) } })),
        ]);
        return Ok(kept(ctx, out));
    }
    if steps_since_wait(&log) >= RUNAWAY_STEPS && !checking {
        let reason = runaway_reason();
        raise_stopped(ctx, row, &step, Some(&reason), true).await?;
        log.push(log_entry(ctx.now(), Some(&step_id), "stopped", Some(&reason), Obj::new()));
        let out = object(vec![("enrollmentId", json!(row.id)), ("stepId", json!(step_id)), ("outcome", json!("stopped")), ("output", Value::Null), (STEP_CONTROL, json!({ "end": true }))]);
        return save(ctx, row, log, None, Value::Null, out, Some(&reason)).await;
    }
    let back = loop_bodies(&definition);
    let after = |next: Option<String>, from: &str| -> Option<String> { next.or_else(|| back.get(from).cloned()) };
    if checking && waits_for_send(&step) {
        let checked = send_check(ctx, log, &step).await?;
        let out = object(vec![
            ("enrollmentId", json!(row.id)),
            ("stepId", json!(step_id)),
            ("outcome", json!(checked.outcome)),
            ("output", checked.output.clone()),
            (STEP_CONTROL, json!({ "branch": checked.branch })),
        ]);
        let next = if checked.branch == SEND_BRANCH.on { after(next_of(&step).map(str::to_owned), &step_id) } else { Some(step_id.clone()) };
        return save(ctx, row, checked.log, next, Value::Null, out, None).await;
    }
    let reads = step_reads(ctx, row, &definition, &step).await?;
    let check = checking && waits_in_place(&step);
    let run_of = |row: &EnrollmentRow, log: &[Value], check: bool, held| {
        let log = Arc::<[Value]>::from(log);
        let (values, untrusted) = with_log(&reads, log.clone());
        StepRun {
            ctx: ctx.clone(),
            row: row.clone(),
            pinned: pinned.clone(),
            record: reads.record.clone(),
            values,
            untrusted,
            facts: reads.facts.clone(),
            log,
            check,
            held,
        }
    };
    let mut run = run_of(row, &log, check, Some(held));
    let done = run_step(&mut run, &step).await?;
    run.retake(&step_id).await?;
    row.record_id = run.row.record_id;
    if let Some(message_id) = &done.message_id {
        note_send_step(db_of(ctx)?, &SendStepNote { message_id: message_id.clone(), enrollment_id: row.id.clone(), step_id: step_id.clone() }).await?;
    }
    if done.outcome == "skipped" || done.setup {
        raise_stopped(ctx, row, &step, done.reason.as_deref(), done.setup).await?;
    }
    if done.outcome == "skipped" && kind_of(&step) == "task" && done.reason.as_deref() == Some(NO_OWNER) {
        raise_no_owner(ctx, row, &step).await?;
    }
    if done.outcome == "skipped" || done.outcome == "failed" {
        notice_failure(ctx, row, &step, done.reason.as_deref()).await?;
    } else if done.outcome == "done" || done.outcome == "branched" {
        clear_stopped(ctx, row, &step).await?;
    }
    menu_fallback(ctx, row, &definition, &done.outcome).await?;
    let mut entry = log_entry(ctx.now(), Some(&step_id), &done.outcome, done.reason.as_deref(), entry_extra(&done, &contracts, kind_of(&step), true));
    if done.visitor_data || reads_visitor(&step, &run.untrusted) {
        entry = with_key(entry, "visitorData", Value::Bool(true));
    }
    match done.replaces {
        Some(at) if at >= 0 && (at as usize) < log.len() => log[at as usize] = entry,
        Some(at) if at >= 0 => {
            log.resize(at as usize, Value::Null);
            log.push(entry);
        }
        _ => {
            if let Some(to) = done.trim_to {
                truncate(&mut log, to);
            }
            log.push(entry);
        }
    }
    let held = waits_in_place(&step) || (kind_of(&step) == "loop" && !is_disabled(&step)) || windowed_step(&step);
    let stops = done.stops == Some(true);
    let branch: Option<String> = done.branch.clone().or_else(|| done.engine_branch.clone()).or_else(|| {
        if waits_for_send(&step) {
            Some(SEND_BRANCH.on.to_owned())
        } else if held && !stops {
            Some(HELD.on.to_owned())
        } else {
            None
        }
    });
    let skip_reason = if done.outcome == "skipped" { done.reason.clone().filter(|r| !r.is_empty()) } else { None };
    let control: Option<Value> = if done.ended.is_some() && done.branch.is_none() && done.engine_branch.is_none() {
        Some(json!({ "end": true }))
    } else if let Some(branch) = &branch {
        let mut c = Map::new();
        c.insert("branch".into(), json!(branch));
        if let Some(reason) = &skip_reason {
            c.insert("skipped".into(), json!({ "reason": units(reason, 500) }));
        }
        Some(Value::Object(c))
    } else {
        skip_reason.as_ref().map(|reason| json!({ "skipped": { "reason": units(reason, 500) } }))
    };
    let next = if stops || done.ended.is_some() { None } else { after(done.next.clone(), &step_id) };
    if DECIDES.contains(&kind_of(&step)) && !check && done.waiting.is_null() && !stops && done.ended.is_none() && next.is_some() {
        let mut at: Option<String> = next.clone();
        let mut ran = 0usize;
        let budget = MOST_AT_ONCE.min((RUNAWAY_STEPS - 1).saturating_sub(steps_since_wait(&log)));
        loop {
            let on = at.as_deref().and_then(|a| step_of(&definition, a)).cloned();
            let Some(on) = on.filter(|on| quick(on, reads.reads)) else { break };
            if ran >= budget {
                break;
            }
            let mut run = run_of(row, &log, false, None);
            let did = run_step(&mut run, &on).await?;
            if did.outcome == "skipped" {
                raise_stopped(ctx, row, &on, did.reason.as_deref(), did.setup).await?;
            }
            let mut logged = log_entry(ctx.now(), Some(id_of(&on)), &did.outcome, did.reason.as_deref(), entry_extra(&did, &contracts, kind_of(&on), false));
            if did.visitor_data || reads_visitor(&on, &run.untrusted) {
                logged = with_key(logged, "visitorData", Value::Bool(true));
            }
            if let Some(to) = did.trim_to {
                truncate(&mut log, to);
            }
            log.push(logged);
            ran += 1;
            let did_stops = did.stops == Some(true);
            at = if did_stops || did.ended.is_some() { None } else { did.next.clone().or_else(|| back.get(id_of(&on)).cloned()) };
            if !did.waiting.is_null() || did_stops || did.ended.is_some() {
                break;
            }
        }
        if ran > 0 {
            let control = match &at {
                None => json!({ "end": true }),
                Some(at) => json!({ "goto": at }),
            };
            let out = object(vec![("enrollmentId", json!(row.id)), ("stepId", json!(step_id)), ("outcome", json!(done.outcome)), ("output", done.output.clone()), (STEP_CONTROL, control)]);
            return save(ctx, row, log, at, Value::Null, out, None).await;
        }
    }
    let mut out = object(vec![("enrollmentId", json!(row.id)), ("stepId", json!(step_id)), ("outcome", json!(done.outcome)), ("output", done.output.clone())]);
    if let Some(until) = done.until.as_ref().filter(|u| !u.is_empty()) {
        out = with_key(out, "until", json!(until));
    }
    if let Some(control) = control {
        out = with_key(out, STEP_CONTROL, control);
    }
    save(ctx, row, log, next, done.waiting.clone(), out, done.ended.as_deref()).await
}

async fn hook_enrol(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let none = |ctx: &Ctx| kept(ctx, json!({ "enrolled": [] }));
    let data = input.get("data").and_then(Value::as_object).cloned().unwrap_or_default();
    let hook = data.get("hook").and_then(Value::as_object);
    let workflow_id = hook.and_then(|h| h.get("workflowId")).and_then(Value::as_str).map(str::to_owned);
    let trigger_id = hook.and_then(|h| h.get("triggerId")).and_then(Value::as_str).map(str::to_owned);
    let own_id = ctx.tenant.principal.id.split('/').next().unwrap_or("").to_owned();
    let activity_id = s(&input, "activityId").map(str::to_owned);
    let (Some(workflow_id), Some(trigger_id), Some(activity_id)) = (workflow_id, trigger_id, activity_id) else { return Err(not_found().into()) };
    if s(&input, "type") != Some(HOOK_EVENT) || workflow_id != own_id {
        return Err(not_found().into());
    }
    let took = db.query("SELECT action FROM activity_log WHERE account_id = tenancy.account_id() AND id = $1", &[Param::from(&activity_id)]).await?;
    if took.first().and_then(|r| r.str("action")).as_deref() != Some(HOOK_RECEIVE) {
        return Err(not_found().into());
    }
    let rows = db
        .query(
            "SELECT live_version, status FROM workflows WHERE account_id = tenancy.account_id() AND sub_account_id = tenancy.sub_account_id() AND id = $1 AND deleted_at IS NULL",
            &[Param::from(&workflow_id)],
        )
        .await?;
    let Some(row) = rows.first() else { return Ok(none(&ctx)) };
    let live = row.i64("live_version");
    let Some(live) = live.filter(|_| row.string("status") == "published") else { return Ok(none(&ctx)) };
    let version = version_of(db, &ctx.tenant.account_id, &workflow_id, live).await?;
    let trigger = match &version {
        Some(version) => triggers_of(&parse_definition_value(&version.definition)?).into_iter().find(|t| s(t, "id") == Some(trigger_id.as_str()) && s(t, "kind") == Some("inbound-webhook")),
        None => None,
    };
    let Some(trigger) = trigger else { return Ok(none(&ctx)) };
    let text_of = |name: &str| -> Option<String> {
        match data.get(name) {
            Some(Value::String(v)) if !js_trim(v).is_empty() => Some(js_trim(v).to_owned()),
            _ => None,
        }
    };
    let email = text_of("email");
    let phone = text_of("phone");
    let mut contact_id = match &email {
        Some(email) => contact_by(&ctx, "email", &email.to_lowercase()).await?,
        None => None,
    };
    if contact_id.is_none()
        && let Some(phone) = &phone
    {
        contact_id = contact_by(&ctx, "phone", phone).await?;
    }
    let may_add = trigger.get("options").and_then(|o| o.get("mayAddContacts")) == Some(&Value::Bool(true));
    if contact_id.is_none() && may_add && (email.is_some() || phone.is_some()) {
        let mut asked = Map::new();
        if let Some(email) = &email {
            asked.insert("email".into(), json!(email));
        }
        if let Some(phone) = &phone {
            asked.insert("phone".into(), json!(phone));
        }
        asked.insert("source".into(), json!("Inbound webhook"));
        let made = act(&ctx, "contacts.upsert", Value::Object(asked), "contact", None, None).await?;
        let made_id = made.get("contact").and_then(|c| c.get("id")).and_then(Value::as_str).ok_or_else(|| Error::other("Cannot read properties of undefined (reading 'id')"))?;
        contact_id = Some(made_id.to_owned());
    }
    let Some(contact_id) = contact_id else { return Ok(none(&ctx)) };
    let mut facts = data.clone();
    facts.insert("eventId".into(), input.get("eventId").cloned().unwrap_or(Value::Null));
    facts.insert("at".into(), input.get("occurredAt").cloned().unwrap_or(Value::Null));
    let firing = Firing { kind: "inbound-webhook".to_owned(), record_kind: Some("contact".to_owned()), record_id: Some(contact_id), facts, ..Firing::default() };
    let enrolled = enrol_firings(&ctx, &fired_event(&input), &[firing]).await?;
    Ok(if enrolled.is_empty() && !ctx.activity.recorded() { none(&ctx) } else { enrolled_out(&enrolled) })
}

async fn approve(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if !ctx.approved {
        let kind = if s(&input, "kind") == Some("bulk-delete") { SensitiveKind::BulkDelete } else { SensitiveKind::SendOutsideLimit };
        return Err(Error::NeedsPerson(NeedsPerson { kind, message: s(&input, "reason").unwrap_or("").to_owned(), count: None, cost: None, later: false }));
    }
    Ok(kept(&ctx, json!({ "approved": true })))
}

async fn test_step(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let workflow_id = s(&input, "workflowId").unwrap_or("").to_owned();
    let workflow = workflow_or_404(db, &scope, &workflow_id, false, false).await?;
    let asked_version = input.get("version").and_then(Value::as_i64);
    let version = match asked_version {
        None => None,
        Some(n) => version_of(db, &workflow.account_id, &workflow.id, n).await?,
    };
    let revision = input.get("revision").and_then(Value::as_i64).unwrap_or(0);
    if if asked_version.is_none() { workflow.revision != revision } else { version.is_none() } {
        return Err(invalid("revision", "The workflow changed while it was tested; test it again.").into());
    }
    let definition = parse_definition_value(version.as_ref().map_or(&workflow.draft, |v| &v.definition))?;
    let step = step_of(&definition, s(&input, "stepId").unwrap_or("")).cloned();
    let (Some(step), Some(sub_account_id)) = (step, scope.sub_account_id.clone()) else { return Err(not_found().into()) };
    let place = Place { sub_account_id: sub_account_id.clone(), account_id: scope.account_id.clone() };
    let found = match s(&input, "recordId") {
        None => None,
        Some(record_id) => find_records(db, &place, &[record_id.to_owned()], false).await?.get(record_id).cloned(),
    };
    let log: Vec<Value> = input.get("log").and_then(Value::as_array).cloned().unwrap_or_default();
    let row = EnrollmentRow {
        sub_account_id: sub_account_id.clone(),
        account_id: scope.account_id.clone(),
        id: s(&input, "testId").unwrap_or("").to_owned(),
        workflow_id: workflow.id.clone(),
        workflow_name: None,
        version: version.as_ref().map_or(0, |v| v.number),
        record_kind: found.as_ref().map(|f| f.kind.clone()),
        record_id: found.as_ref().map(|f| f.id.clone()),
        status: "active".to_owned(),
        current_step_id: Some(id_of(&step).to_owned()),
        waiting_on: Value::Null,
        started_by: json!({ "kind": "test", "principal": { "kind": ctx.tenant.principal.kind.as_str(), "id": ctx.tenant.principal.id }, "triggerId": null, "eventId": null, "workflowId": null }),
        started_at: iso_ms(ctx.now()),
        ended_at: None,
        end_reason: None,
        ended_by: Value::Null,
        test: true,
        log: log.clone(),
        row_version: 0,
        next_run_at: None,
    };
    let steps = steps_of(&definition);
    let pinned = Arc::new(Pinned {
        definition: definition.clone(),
        contracts: Obj::new(),
        type_: workflow.type_.clone(),
        sub_account_id: workflow.sub_account_id.clone(),
        pins: version.as_ref().map_or(json!([]), |v| v.pins.clone()),
        windows: Some(steps.iter().map(|s| window_id(id_of(s))).collect()),
        until_timers: Some(steps.iter().map(|s| timer_id(id_of(s))).collect()),
    });
    let reads = step_reads(&ctx, &row, &definition, &step).await?;
    let log = Arc::<[Value]>::from(log);
    let (values, untrusted) = with_log(&reads, log.clone());
    let branches = branches_of(&step);
    let answer = |done: Done, sends: Vec<Value>| -> Value {
        if !ctx.activity.recorded() && done.waiting.get("kind").and_then(Value::as_str) != Some("problem") {
            ctx.activity.keep();
        }
        let next = if done.stops == Some(true) || done.ended.is_some() { None } else { done.next.clone().or_else(|| loop_bodies(&definition).get(id_of(&step)).cloned()) };
        let changes: Vec<Value> = done.calls.clone().unwrap_or_default().into_iter().map(|(tool, input)| json!({ "tool": tool, "input": input })).collect();
        object(vec![
            ("stepId", json!(id_of(&step))),
            ("outcome", json!(done.outcome)),
            ("branch", opt(&done.branch)),
            ("reason", opt(&done.reason)),
            ("reads", Value::Null),
            ("changes", Value::Array(changes)),
            ("sends", Value::Array(sends)),
            ("output", done.output.clone()),
            ("next", json!(next)),
            ("waiting", json!(done.outcome == "waiting")),
            ("visitorData", json!(done.visitor_data || reads_visitor(&step, &untrusted))),
            ("trimTo", json!(done.trim_to)),
        ])
    };
    let onward = |done: Done| -> Done {
        match branches.first() {
            Some(first) if done.next.is_none() => Done { outcome: "branched".to_owned(), branch: s(first, "id").map(str::to_owned), next: next_of(first).map(str::to_owned), ..done },
            _ => done,
        }
    };
    let dry = input.get("dry") == Some(&Value::Bool(true));
    let plain_here = |outcome: &str, reason: Option<&str>| plain(next_of(&step), outcome, reason.map(str::to_owned));
    if dry && !DECIDES.contains(&kind_of(&step)) {
        if is_disabled(&step) {
            return Ok(answer(plain_here("switched-off", Some("The step is switched off.")), Vec::new()));
        }
        if kind_of(&step) == "wait" {
            return Ok(answer(plain_here("waiting", Some("The test waits here. Run it again with Skip waits on to pass waits at once.")), Vec::new()));
        }
        let planning = Planning { ctx: ctx.clone(), record: reads.record.clone(), values: values.clone(), untrusted: untrusted.clone(), facts: reads.facts.clone(), row: PlanRow::of(&row), pinned: pinned.clone() };
        let plan = match plan_of(&planning, &step).await {
            Ok(plan) => plan,
            Err(error) => match Refused::of(&error) {
                Some(refused) => return Ok(answer(plain_here("skipped", Some(&refused.message)), Vec::new())),
                None => return Err(error),
            },
        };
        let calls = match plan {
            None => return Ok(answer(onward(plain_here("done", None)), Vec::new())),
            Some(Plan::Skip(skip)) => return Ok(answer(plain_here("skipped", Some(&skip)), Vec::new())),
            Some(Plan::Calls { calls, .. }) => calls,
        };
        let listed = Done { calls: Some(calls.iter().map(|c| (c.tool.clone(), c.input.clone())).collect()), ..plain_here("done", None) };
        if kind_of(&step) != "send" {
            return Ok(answer(onward(listed), Vec::new()));
        }
        let channel = step.get("channel").cloned().unwrap_or(Value::Null);
        let held = if channel == json!("email") { reads.record.get("email") } else { reads.record.get("phone") };
        let to = text(held.filter(|v| !v.is_null()).or_else(|| step.get("address")));
        let source = [step.get("body"), step.get("subject")].into_iter().flatten().find(|v| !v.is_null()).and_then(Value::as_str).unwrap_or("").to_owned();
        let body = render(&source, &*values, false);
        return Ok(answer(listed, vec![json!({ "channel": channel, "to": to, "body": body })]));
    }
    if !is_disabled(&step) && WAITS_ON_LIVE.contains(&kind_of(&step)) {
        return Ok(answer(plain(Some(id_of(&step)), "waiting", Some("Waits here in a live run.".to_owned())), Vec::new()));
    }
    let ran = if dry && kind_of(&step) == "formatter" {
        let mut without = step.as_object().cloned().unwrap_or_default();
        without.remove("writeTo");
        Value::Object(without)
    } else {
        step.clone()
    };
    let mut run = StepRun {
        ctx: ctx.clone(),
        row: row.clone(),
        pinned: pinned.clone(),
        record: reads.record.clone(),
        values: values.clone(),
        untrusted: untrusted.clone(),
        facts: reads.facts.clone(),
        log,
        check: false,
        held: None,
    };
    let done = run_step(&mut run, &ran).await?;
    let done = if done.engine_branch.as_deref() == Some(SEND_BRANCH.sending) { Done { outcome: "done".to_owned(), next: next_of(&step).map(str::to_owned), ..done } } else { done };
    Ok(answer(done, Vec::new()))
}

fn steps_since_wait(log: &[Value]) -> usize {
    let mut n = 0;
    for entry in log.iter().rev() {
        if entry.is_null() || entry.get("stepId").is_none_or(Value::is_null) || entry.get("outcome").and_then(Value::as_str) == Some("waiting") {
            break;
        }
        n += 1;
    }
    n
}

async fn removals_under_grant(ctx: &Ctx, workflow_id: &str, sponsor: Option<&str>) -> Result<i64, Error> {
    let agents: Vec<String> = INTERNAL_AGENTS.iter().map(|k| k.as_str().to_owned()).collect();
    let rows = db_of(ctx)?
        .query(
            "SELECT count(*) AS n FROM activity_log e JOIN activity_log_lines l ON l.account_id = e.account_id AND l.entry_id = e.id
      WHERE e.account_id = $1 AND e.at > now() - interval '30 days' AND e.undo_of IS NULL
        AND ((e.principal_kind = 'workflow' AND (e.principal_id = $2 OR e.principal_id LIKE $2 || '/%'))
          OR ($3::text IS NOT NULL AND e.principal_kind = ANY ($4::text[]) AND e.on_behalf_of = $3))
        AND l.before IS NOT NULL AND coalesce(l.before ->> 'deletedAt', l.before ->> 'deleted_at') IS NULL
        AND (l.after IS NULL OR coalesce(l.after ->> 'deletedAt', l.after ->> 'deleted_at') IS NOT NULL)",
            &[Param::from(&ctx.tenant.account_id), Param::from(workflow_id), Param::from(sponsor.map(str::to_owned)), Param::from(agents)],
        )
        .await?;
    Ok(rows.first().and_then(|r| r.i64("n")).unwrap_or(0))
}

async fn hold_removals(ctx: &Ctx, row: &EnrollmentRow, step: &Value, removing: i64) -> Result<(), Error> {
    if ctx.grant_id.is_none() || removing == 0 {
        return Ok(());
    }
    let before = removals_under_grant(ctx, &row.workflow_id, ctx.tenant.principal.on_behalf_of.as_deref()).await?;
    if before + removing <= GRANT_DELETES {
        return Ok(());
    }
    ask_person(
        ctx,
        row,
        step,
        "bulk-delete",
        &format!("The agent that published this workflow and the workflow removed {before} Records in the last 30 days; removing {removing} more passes the {GRANT_DELETES} its Grant allows without a person."),
    )
    .await
}

async fn contact_by(ctx: &Ctx, field: &str, value: &str) -> Result<Option<String>, Error> {
    let db = db_of(ctx)?;
    let place = Place { sub_account_id: ctx.tenant.sub_account_id.clone().unwrap_or_default(), account_id: ctx.tenant.account_id.clone() };
    let env = filter_env(db, &place, "contact", Reader::Context(ctx), FilterEnvOptions::default()).await?;
    let filter = json!({ "field": field, "op": "is", "value": value });
    let options = QueryOptions { filter: Some(&filter), sort: vec![Sort { field: "createdAt".to_owned(), direction: "asc".to_owned() }], limit: Some(1), ..QueryOptions::default() };
    let found = query_records(db, &env, &ctx.visibility, &options).await?;
    Ok(found.ids.into_iter().next())
}

struct Told {
    trigger: Value,
    matched: bool,
    reason: Option<String>,
}

pub async fn enrol_firings(ctx: &Ctx, input: &FiredEvent, firings: &[Firing]) -> Result<Vec<Enrolled>, Error> {
    let db = db_of(ctx)?;
    let sub = ctx.tenant.sub_account_id.clone().unwrap_or_default();
    let mut enrolled: Vec<Enrolled> = Vec::new();
    if firings.is_empty() {
        return Ok(enrolled);
    }
    let mut kinds: Vec<String> = Vec::new();
    for firing in firings {
        if !kinds.contains(&firing.kind) {
            kinds.push(firing.kind.clone());
        }
    }
    let own = db
        .query(
            "SELECT w.id, w.live_version, v.definition FROM workflows w
       JOIN workflow_versions v ON v.account_id = w.account_id AND v.workflow_id = w.id AND v.number = w.live_version
      WHERE w.account_id = $1 AND w.sub_account_id = $2 AND w.status = 'published' AND w.deleted_at IS NULL
        AND EXISTS (SELECT 1 FROM jsonb_array_elements(coalesce(v.definition -> 'triggers', '[]')) t WHERE t ->> 'kind' = ANY ($3::text[]))
      ORDER BY w.created_at, w.id",
            &[Param::from(&ctx.tenant.account_id), Param::from(&sub), Param::from(kinds.clone())],
        )
        .await?;
    let account = db.query("SELECT id, live_version, definition FROM workflows_account_listeners($1::text[])", &[Param::from(kinds)]).await?;
    let rows: Vec<Listener> = own.iter().chain(account.iter()).map(Listener::from_row).collect();
    let place = Place { sub_account_id: sub.clone(), account_id: ctx.tenant.account_id.clone() };
    let mut record_ids: Vec<String> = Vec::new();
    for firing in firings {
        if let Some(id) = &firing.record_id
            && !record_ids.contains(id)
        {
            record_ids.push(id.clone());
        }
    }
    if !rows.is_empty() {
        take_records(db, &place, &record_ids, &[]).await?;
    }
    let records = find_records(db, &place, &record_ids, false).await?;
    for row in &rows {
        let definition = parse_definition_value(&row.definition)?;
        let triggers = triggers_of(&definition);
        let mut started: HashSet<String> = HashSet::new();
        let mut sees: Option<madops_base::record::access::SeesRecord> = None;
        let sight = workflow_sight(ctx, &place, &row.id);
        let tried: Arc<Mutex<Option<Told>>> = Arc::new(Mutex::new(None));
        let missed = {
            let tried = tried.clone();
            move |trigger: &Value, reason: &str| {
                let mut told = tried.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if told.as_ref().is_none_or(|t| !t.matched) {
                    *told = Some(Told { trigger: trigger.clone(), matched: false, reason: Some(reason.to_owned()) });
                }
            }
        };
        for fired in firings {
            let run_key = fired.record_id.clone().unwrap_or_else(|| format!("event:{}", input.event_id));
            if started.contains(&run_key) {
                continue;
            }
            let record = match &fired.record_id {
                None => None,
                Some(id) => match records.get(id) {
                    Some(record) if record.deleted_at.is_none() => Some(record.clone()),
                    _ => continue,
                },
            };
            if !triggers.iter().any(|t| s(t, "kind") == Some(fired.kind.as_str())) {
                continue;
            }
            let firing = sight.seen(fired).await?;
            let mut chosen: Option<Value> = None;
            let hook = firing.facts.get("hook").filter(|h| h.is_object() || h.is_array());
            for t in &triggers {
                if s(t, "kind") != Some(firing.kind.as_str()) {
                    continue;
                }
                if let Some(hook) = hook
                    && (hook.get("workflowId") != Some(&json!(row.id)) || hook.get("triggerId") != t.get("id"))
                {
                    continue;
                }
                let options = t.get("options").and_then(Value::as_object).cloned().unwrap_or_default();
                if !options_hold(&options, &firing) {
                    missed(t, "options");
                    continue;
                }
                if !filter_holds(&sight, t.get("filter"), &firing).await? {
                    missed(t, "filter");
                    continue;
                }
                chosen = Some(t.clone());
                break;
            }
            let Some(trigger) = chosen else { continue };
            if let Some(record) = &record {
                if sees.is_none() {
                    sees = Some(workflow_sees(db, &ctx.tenant.account_id, &row.id).await?);
                }
                if let Some(sees) = &sees
                    && !sees(record.owner_id.as_deref(), &record.follower_ids)
                {
                    missed(&trigger, "not-visible");
                    continue;
                }
            }
            let taken = trigger.clone();
            let why_missed = missed.clone();
            let why: Skipped = Arc::new(move |reason: &str| why_missed(&taken, reason));
            let made = enrol_one(
                ctx,
                row,
                &definition,
                &trigger,
                record.as_ref().map(|r| RecordOf { id: r.id.clone(), kind: r.kind.clone() }),
                firing.facts.clone(),
                &input.event_id,
                firing.needs.as_deref(),
                Some(why),
            )
            .await?;
            let Some(made) = made else { continue };
            started.insert(run_key);
            *tried.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Told { trigger: trigger.clone(), matched: true, reason: None });
            enrolled.push(Enrolled { workflow_id: row.id.clone(), trigger_id: s(&trigger, "id").unwrap_or("").to_owned(), record_id: firing.record_id.clone(), enrollment_id: made.id });
        }
        let told = tried.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        if let Some(told) = told
            && told.reason.as_deref() != Some("replayed")
        {
            let at = input.occurred_at.clone().unwrap_or_else(|| iso_ms(ctx.now()));
            let data = json!({
                "tryId": new_id(),
                "workflowId": row.id,
                "triggerId": told.trigger.get("id").cloned().unwrap_or(Value::Null),
                "triggerKind": told.trigger.get("kind").cloned().unwrap_or(Value::Null),
                "matched": told.matched,
                "reason": told.reason,
                "at": at,
            });
            ctx.activity.event(BusinessEventInput::new(TRIGGER_TRIED, data.as_object().cloned().unwrap_or_default()));
        }
    }
    Ok(enrolled)
}

fn replanned(kind: &str) -> Option<(&'static str, &'static [&'static str])> {
    match kind {
        "contact" => Some(("record.date", &[RECORDS_CHANGED, "contacts.created"])),
        "task" => Some(("task.due", &[RECORDS_CHANGED, "tasks.created"])),
        "opportunity" => Some(("opportunity.stale", &[RECORDS_CHANGED, "opportunities.created", "opportunities.stage-changed", "opportunities.status-changed"])),
        _ => None,
    }
}

async fn replan_timed(ctx: &Ctx, input: &FiredEvent) -> Result<(), Error> {
    let found = input.record_kind.as_deref().filter(|k| !k.is_empty()).and_then(replanned);
    let (Some((kind, types)), Some(record_id), Some(sub)) = (found, &input.record_id, &ctx.tenant.sub_account_id) else { return Ok(()) };
    if !types.contains(&input.type_.as_str()) {
        return Ok(());
    }
    let db = db_of(ctx)?;
    let rows = db
        .query(
            "SELECT w.id, w.live_version, v.definition FROM workflows w
       JOIN workflow_versions v ON v.account_id = w.account_id AND v.workflow_id = w.id AND v.number = w.live_version
      WHERE w.account_id = $1 AND w.sub_account_id = $2 AND w.status IN ('published', 'paused') AND w.deleted_at IS NULL
        AND EXISTS (SELECT 1 FROM jsonb_array_elements(coalesce(v.definition -> 'triggers', '[]')) t WHERE t ->> 'kind' = $3)",
            &[Param::from(&ctx.tenant.account_id), Param::from(sub), Param::from(kind)],
        )
        .await?;
    let mut place_zone: Option<Option<String>> = None;
    for row in rows.iter().map(Listener::from_row) {
        let definition = parse_definition_value(&row.definition)?;
        for trigger in triggers_of(&definition) {
            if s(&trigger, "kind") != Some(kind) {
                continue;
            }
            let place = Place { sub_account_id: sub.clone(), account_id: ctx.tenant.account_id.clone() };
            if kind == "opportunity.stale" {
                replan_stale(db, &place, &row.id, &trigger, std::slice::from_ref(record_id)).await?;
            } else {
                if place_zone.is_none() {
                    place_zone = Some(place_zone_of(ctx).await?);
                }
                let zone = place_zone.clone().flatten();
                replan_dates(db, &place, &row.id, &definition, &trigger, std::slice::from_ref(record_id), zone.as_deref()).await?;
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn enrol_one(
    ctx: &Ctx,
    row: &Listener,
    definition: &Value,
    trigger: &Value,
    record: Option<RecordOf>,
    facts: Obj,
    event_id: &str,
    needs: Option<&[(String, Need)]>,
    why: Option<Skipped>,
) -> Result<Option<EnrollmentRow>, Error> {
    let db = db_of(ctx)?;
    if let Some(record) = &record {
        db.query("SELECT pg_advisory_xact_lock(hashtext($1))", &[Param::from(format!("workflows.enrol:{}:{}", row.id, record.id))]).await?;
        let mine = enrollments_here(
            db,
            "e.account_id = $1 AND e.workflow_id = $2 AND e.record_id = $3 AND NOT e.test",
            &[Param::from(&ctx.tenant.account_id), Param::from(&row.id), Param::from(&record.id)],
            false,
            None,
        )
        .await?;
        if mine.iter().any(|e| e.status == "active") {
            if let Some(why) = &why {
                why("already-active");
            }
            return Ok(None);
        }
        let reentry = definition.get("settings").and_then(|s| s.get("reentry")).is_some_and(truthy);
        if !mine.is_empty() && !reentry {
            if let Some(why) = &why {
                why("reentry-off");
            }
            return Ok(None);
        }
    }
    let principal = match facts.get("actor") {
        Some(Value::Object(actor)) if actor.contains_key("kind") && actor.contains_key("id") => {
            json!({ "kind": crate::js::string(actor.get("kind")), "id": crate::js::string(actor.get("id")) })
        }
        _ => Value::Null,
    };
    let mut extra = Obj::new();
    extra.insert("input".into(), Value::Object(facts.clone()));
    let started = log_entry(ctx.now(), None, "started", Some(&format!("Started by the trigger {}.", trigger_words(trigger))), extra);
    let sight = needs.map(|n| needs_json(n));
    let started = with_sight(&started, sight.as_ref().and_then(Value::as_object));
    start_enrollment(
        ctx,
        &StartInput {
            workflow_id: row.id.clone(),
            version: row.live_version,
            definition: definition.clone(),
            record,
            started_by: json!({ "kind": "trigger", "principal": principal, "triggerId": trigger.get("id").cloned().unwrap_or(Value::Null), "eventId": event_id, "workflowId": null }),
            started,
            event_id: Some(event_id.to_owned()),
            start: s(trigger, "start").map(str::to_owned),
            skipped: why,
        },
    )
    .await
}

pub fn trigger_words(trigger: &Value) -> String {
    if let Some(Value::String(named)) = trigger.get("name")
        && !js_trim(named).is_empty()
    {
        return js_trim(named).to_owned();
    }
    let words = TRIGGER_BY_KIND.get(kind_of(trigger)).map_or("of this workflow", |spec| spec.description);
    let main = trigger.get("options").and_then(Value::as_object).and_then(|options| {
        options.values().find_map(|value| match value {
            Value::String(v) if !js_trim(v).is_empty() && !is_uuid_head(v) => Some(v.clone()),
            _ => None,
        })
    });
    match main {
        Some(main) => format!("{words}: {main}"),
        None => words.to_owned(),
    }
}

fn is_uuid_head(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 14
        && bytes[..8].iter().all(u8::is_ascii_hexdigit)
        && bytes[8] == b'-'
        && bytes[9..13].iter().all(u8::is_ascii_hexdigit)
        && bytes[13] == b'-'
}

static PINNED: LazyLock<Mutex<(HashMap<String, Arc<Pinned>>, VecDeque<String>)>> = LazyLock::new(|| Mutex::new((HashMap::new(), VecDeque::new())));

pub async fn pinned_of(db: &Db, row: &EnrollmentRow) -> Result<Arc<Pinned>, Error> {
    let key = format!("{}/{}", row.account_id, row.id);
    if let Some(hit) = PINNED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).0.get(&key) {
        return Ok(hit.clone());
    }
    let pinned = Arc::new(read_pinned(db, row).await?);
    let mut held = PINNED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if !held.0.contains_key(&key) {
        if held.0.len() >= PINNED_MOST
            && let Some(oldest) = held.1.pop_front()
        {
            held.0.remove(&oldest);
        }
        held.1.push_back(key.clone());
    }
    held.0.insert(key, pinned.clone());
    Ok(pinned)
}

fn strings_in(value: &Value) -> Vec<String> {
    value.as_array().map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

async fn read_pinned(db: &Db, row: &EnrollmentRow) -> Result<Pinned, Error> {
    let rows = db
        .query(
            "SELECT v.definition -> 'builder' AS builder,
            ARRAY(SELECT s ->> 'id' FROM jsonb_array_elements(coalesce(v.definition -> 'steps', '[]')) s WHERE s ->> 'id' LIKE '%\\_\\_timer' AND s ? 'until') AS until_timers,
            ARRAY(SELECT s ->> 'id' FROM jsonb_array_elements(coalesce(v.definition -> 'steps', '[]')) s WHERE s ->> 'id' LIKE '%\\_\\_window') AS windows
       FROM engine.enrollment e
       JOIN engine.workflow_version v ON v.account_id = e.account_id AND v.id = e.workflow_version_id
      WHERE e.account_id = $1 AND e.sub_account_id = $2 AND e.id = $3",
            &[Param::from(&row.account_id), Param::from(&row.sub_account_id), Param::from(&row.id)],
        )
        .await?;
    let first = rows.first();
    let kept_builder = first.map(|r| r.value("builder")).unwrap_or(Value::Null);
    if let Some(definition) = kept_builder.get("definition").filter(|d| truthy(d)) {
        let definition = parse_definition_value(definition)?;
        let contracts = recorded_contracts(kept_builder.get("contracts").unwrap_or(&Value::Null), &definition);
        let type_ = match kept_builder.get("type") {
            Some(Value::String(t)) => t.clone(),
            _ => String::new(),
        };
        let sub_account_id = kept_builder.get("subAccountId").and_then(Value::as_str).map(str::to_owned);
        let pins = kept_builder.get("pins").filter(|p| !p.is_null()).cloned().unwrap_or(json!([]));
        let windows = first.map(|r| strings_in(&r.value("windows"))).unwrap_or_default();
        let until_timers = first.map(|r| strings_in(&r.value("until_timers"))).unwrap_or_default();
        return Ok(Pinned { definition, contracts, type_, sub_account_id, pins, windows: Some(windows), until_timers: Some(until_timers) });
    }
    let version = version_of(db, &row.account_id, &row.workflow_id, row.version).await?;
    let definition = parse_definition_value(version.as_ref().map_or(&json!({}), |v| &v.definition))?;
    let own = db.query("SELECT type, sub_account_id FROM workflows WHERE account_id = $1 AND id = $2", &[Param::from(&row.account_id), Param::from(&row.workflow_id)]).await?;
    let contracts = recorded_contracts(version.as_ref().map_or(&Value::Null, |v| &v.contracts), &definition);
    let type_ = own.first().map(|r| r.string("type")).unwrap_or_default();
    let sub_account_id = match own.first() {
        Some(r) => r.str("sub_account_id"),
        None => Some(row.sub_account_id.clone()),
    };
    let pins = version.as_ref().map_or(json!([]), |v| v.pins.clone());
    Ok(Pinned { definition, contracts, type_, sub_account_id, pins, windows: None, until_timers: None })
}

pub struct RecordValues {
    pub record: Obj,
    pub values: Values,
    pub visitor: Untrusted,
}

pub async fn record_values(ctx: &Ctx, record_id: &str, trigger: Obj, used: &[String], named: Option<&[String]>) -> Result<RecordValues, Error> {
    let named = named.unwrap_or(used);
    let custom = custom_values_for(ctx, used).await?;
    let got = ctx.tools().call("contacts.get", json!({ "id": record_id })).await?;
    let (ok, record) = match got {
        CallResult::Ok { data: Value::Object(data), .. } => (true, data),
        CallResult::Ok { .. } => (true, json!({ "id": record_id }).as_object().cloned().unwrap_or_default()),
        CallResult::Err(_) => (false, json!({ "id": record_id }).as_object().cloned().unwrap_or_default()),
    };
    let fields: Obj = match record.get("fields") {
        Some(Value::Object(f)) => f.clone(),
        _ => Obj::new(),
    };
    let place = tenant_place(&ctx.tenant)?;
    let country = contact_phone_country(db_of(ctx)?, &place, named).await?;
    let record_value = Value::Object(record.clone());
    let visitor_set = if ok { Some(visitor_fields_of(db_of(ctx)?, &place, &record_value).await?) } else { None };
    let trigger_value = Value::Object(trigger);
    let held_record = record_value.clone();
    let values: Values = Arc::new(move |name: &str, spot: Option<&MergeSpot>| -> Option<Value> {
        let record = &held_record;
        let nonnull = |v: Option<Value>| v.filter(|v| !v.is_null());
        if custom_value_field(name) {
            return custom(name, spot).map(Value::String);
        }
        if spot.is_some() && contact_phone_field(name) && !name.starts_with("record.fields.") {
            let stored = if name.starts_with("record.") {
                nonnull(record.get("phone").cloned()).or_else(|| contact_merge_value(Some(record), name))
            } else {
                contact_merge_value(Some(record), name)
            };
            return match stored {
                Some(Value::String(phone)) if country.is_some() => Some(Value::String(phone_at(&phone, spot, country.as_deref()))),
                other => nonnull(other),
            };
        }
        if let Some(key) = name.strip_prefix("record.fields.") {
            let stored = fields.get(key).cloned();
            return if stored.is_some() { stored } else { nonnull(contact_merge_value(Some(record), name)) };
        }
        if let Some(key) = name.strip_prefix("record.") {
            return nonnull(record.get(key).cloned()).or_else(|| nonnull(contact_merge_value(Some(record), name))).or_else(|| fields.get(key).cloned());
        }
        if name.starts_with("contact.") {
            return nonnull(contact_merge_value(Some(record), name));
        }
        if let Some(path) = name.strip_prefix("trigger.") {
            let parts: Vec<&str> = path.split('.').collect();
            return own_path(Some(&trigger_value), &parts);
        }
        None
    });
    let visitor: Untrusted = match visitor_set {
        Some(set) => {
            let contact = record_value.clone();
            Arc::new(move |name: &str| visitor_merge_field(&contact, &set, name))
        }
        None => Arc::new(|_: &str| false),
    };
    Ok(RecordValues { record, values, visitor })
}

async fn step_reads(ctx: &Ctx, row: &EnrollmentRow, definition: &Value, step: &Value) -> Result<Reads, Error> {
    let facts = facts_of(&row.log);
    let reads = row.record_kind.as_deref() == Some("contact") && row.record_id.is_some() && reads_record(step);
    let named = merge_fields(step);
    let (mut record, values, visitor): (Obj, Values, Untrusted) = match (&row.record_id, reads) {
        (Some(record_id), true) => {
            let got = record_values(ctx, record_id, facts.clone(), &[], Some(&named)).await?;
            (got.record, got.values, got.visitor)
        }
        _ => {
            let contact_id = if named.iter().any(|n| n.starts_with("contact.")) { step_contact(ctx, &PlanRow::of(row)).await? } else { None };
            let record = object(vec![("id", opt(&row.record_id)), ("kind", opt(&row.record_kind))]).as_object().cloned().unwrap_or_default();
            (record, values_of(row, &facts, contact_id), Arc::new(|_: &str| false))
        }
    };
    if record.get("id").is_none_or(Value::is_null) {
        record.insert("id".into(), opt(&row.record_id));
    }
    let custom = Arc::new(custom_values_for(ctx, &named).await?);
    let from_trigger = untrusted_of(definition, None);
    Ok(Reads { record, values, custom, visitor, from_trigger, facts, reads })
}

fn with_log(reads: &Reads, log_held: Arc<[Value]>) -> (Values, Untrusted) {
    let values = reads.values.clone();
    let custom = reads.custom.clone();
    let visitor = reads.visitor.clone();
    let from_trigger = reads.from_trigger.clone();
    let untrusted: Untrusted = {
        let log = log_held.clone();
        Arc::new(move |name: &str| -> bool {
            if from_trigger(name) || visitor(name) {
                return true;
            }
            if name == "steps" {
                return log.iter().any(|entry| entry.get("visitorData").is_some_and(truthy));
            }
            if !name.starts_with("steps.") {
                return false;
            }
            let id = name.split('.').nth(1).unwrap_or("");
            log.iter().rev().find(|entry| entry.get("stepId").and_then(Value::as_str) == Some(id)).is_some_and(|entry| entry.get("visitorData") == Some(&Value::Bool(true)))
        })
    };
    let in_link = {
        let untrusted = untrusted.clone();
        move |name: &str, value: Option<Value>| -> Option<Value> {
            match value {
                None => None,
                Some(Value::Null) => Some(Value::Null),
                Some(value) if !untrusted(name) => Some(value),
                Some(Value::String(text)) => Some(Value::String(encode_uri_component(&text))),
                Some(value) => Some(Value::String(encode_uri_component(&stringify(&value)))),
            }
        }
    };
    let with_steps: Values = Arc::new(move |name: &str, spot: Option<&MergeSpot>| -> Option<Value> {
        let linked = spot.is_some_and(|s| s.in_link);
        if custom_value_field(name) {
            return custom(name, spot).map(Value::String);
        }
        if !name.starts_with("steps.") {
            let value = values(name, spot);
            return if linked { in_link(name, value) } else { value };
        }
        let mut parts = name.split('.');
        parts.next();
        let step_id = parts.next().unwrap_or("");
        let path: Vec<&str> = parts.collect();
        let answered = log_held.iter().rev().find(|l| l.get("stepId").and_then(Value::as_str) == Some(step_id)).and_then(|l| l.get("output"));
        let value = own_path(answered, &path);
        if linked { in_link(name, value) } else { value }
    });
    (with_steps, untrusted)
}

fn reads_visitor(step: &Value, untrusted: &Untrusted) -> bool {
    if merge_fields(step).iter().any(|name| untrusted(name)) {
        return true;
    }
    kind_of(step) == "update"
        && step.get("changes").and_then(Value::as_array).is_some_and(|changes| {
            changes.iter().any(|change| {
                s(change, "op") == Some("copy")
                    && match change.get("from") {
                        None => false,
                        Some(Value::String(from)) if from.is_empty() => false,
                        Some(from) => untrusted(&format!("record.{}", crate::js::string(Some(from)))),
                    }
            })
        })
}

fn values_of(row: &EnrollmentRow, facts: &Obj, contact_id: Option<String>) -> Values {
    let record_id = row.record_id.clone();
    let facts = Value::Object(facts.clone());
    Arc::new(move |name: &str, _spot: Option<&MergeSpot>| -> Option<Value> {
        if name == "record.id" {
            return Some(opt(&record_id));
        }
        if name.starts_with("contact.") {
            return contact_id.as_ref().and_then(|id| contact_merge_value(Some(&json!({ "id": id })), name)).filter(|v| !v.is_null());
        }
        if let Some(path) = name.strip_prefix("trigger.") {
            let parts: Vec<&str> = path.split('.').collect();
            return own_path(Some(&facts), &parts);
        }
        None
    })
}

fn reads_record(step: &Value) -> bool {
    READS_RECORD.contains(&kind_of(step))
        || (kind_of(step) == "ai" && step.get("source").is_some_and(truthy))
        || merge_fields(step).iter().any(|name| name.starts_with("record.") || name.starts_with("contact."))
}

fn is_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(n, b)| if [8, 13, 18, 23].contains(&n) { *b == b'-' } else { b.is_ascii_hexdigit() })
}

async fn unreached_record(run: &StepRun, step: &Value) -> Result<Option<String>, Error> {
    let row = &run.row;
    let mut named: Vec<(String, Option<String>)> = match &row.record_id {
        None => Vec::new(),
        Some(id) => vec![(id.clone(), None)],
    };
    if kind_of(step) == "tool" {
        let tools = catalogue();
        if let Some(tool) = tools.iter().find(|t| Some(t.name) == s(step, "tool")) {
            let rendered = render_deep(step.get("input").unwrap_or(&Value::Null), &*run.values);
            for one in named_ids(&tool.input, &rendered) {
                if matches!(one.names, NamedBy::Record) && is_uuid(&one.id) {
                    let path: Vec<String> = one.path.iter().map(ToString::to_string).collect();
                    named.push((one.id.clone(), Some(format!("input.{}", path.join(".")))));
                }
            }
        }
    }
    if named.is_empty() {
        return Ok(None);
    }
    let mut ids: Vec<String> = Vec::new();
    for (id, _) in &named {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    let found = find_records(db_of(&run.ctx)?, &Place { account_id: row.account_id.clone(), sub_account_id: row.sub_account_id.clone() }, &ids, false).await?;
    for (id, at) in &named {
        let Some(record) = found.get(id) else { continue };
        if record.deleted_at.is_some() || can_see(&run.ctx, Some(&record.id), record.owner_id.as_deref(), &record.follower_ids) {
            continue;
        }
        let which = match at {
            None => "this Record is not".to_owned(),
            Some(at) => format!("the Record named at {at} is not"),
        };
        return Ok(Some(format!(
            "The publisher's Role reaches only the Records assigned to them, and {which}, so the step did not run. Assign the Record to them, or have someone whose Role reaches it publish the workflow again."
        )));
    }
    Ok(None)
}

async fn run_step(run: &mut StepRun, step: &Value) -> Result<Done, Error> {
    let next = next_of(step);
    let plain_here = |outcome: &str, reason: Option<String>| plain(next, outcome, reason);
    if is_disabled(step) {
        return Ok(plain_here("switched-off", Some("The step is switched off.".to_owned())));
    }
    if !DECIDES.contains(&kind_of(step)) && kind_of(step) != "wait" {
        let unreached = unreached_record(run, step).await?;
        if let Some(unreached) = unreached {
            return Ok(Done { setup: true, stops: if has_branches(step) { Some(true) } else { None }, ..plain_here("skipped", Some(unreached)) });
        }
    }
    match step_body(run, step).await {
        Ok(done) => Ok(done),
        Err(error) => {
            if let Some(message) = WalletRefused::of(&error)
                && pays_wallet(step)
                && (kind_of(step) != "tool" || run.pinned.windows.as_ref().is_some_and(|w| w.contains(&window_id(id_of(step)))))
            {
                return Ok(wallet_wait(id_of(step), &message, timed_now()));
            }
            if let Some(refused) = Refused::of(&error) {
                return Ok(Done { setup: refused.setup, stops: if has_branches(step) { Some(true) } else { None }, ..plain_here("skipped", Some(refused.message)) });
            }
            Err(error)
        }
    }
}

async fn step_body(run: &mut StepRun, step: &Value) -> Result<Done, Error> {
    let ctx = &run.ctx;
    let row = &run.row;
    let next = next_of(step);
    let plain_here = |outcome: &str, reason: Option<String>| plain(next, outcome, reason);
    if kind_of(step) == "send"
        && let Some(late) = late_send(run, step).await?
    {
        return Ok(late);
    }
    let planning = Planning { ctx: ctx.clone(), record: run.record.clone(), values: run.values.clone(), untrusted: run.untrusted.clone(), facts: run.facts.clone(), row: PlanRow::of(row), pinned: run.pinned.clone() };
    if let Some(plan) = plan_of(&planning, step).await? {
        return perform(run, step, plan).await;
    }
    match kind_of(step) {
        "copy-contact" => Ok(plain_here("skipped", Some("Copy Contact must run as the explicit step of a published Account workflow.".to_owned()))),
        "wait" => {
            let seconds = wait_seconds(step);
            if seconds > 0.0 {
                let amount = step.get("for").and_then(|f| f.get("amount")).and_then(Value::as_f64);
                let walled = waits_days(step) && step.get("for").is_some() && run.pinned.until_timers.as_ref().is_some_and(|t| t.contains(&timer_id(id_of(step))));
                if walled && let Some(amount) = amount {
                    let zone = window_zone(ctx, &run.record, &run.pinned).await?;
                    let at = days_later(ctx.now(), amount as i64, &zone);
                    let until = iso_ms(at);
                    let words = format!("Waits {} {}, until {}.", number_string(amount), if amount == 1.0 { "day" } else { "days" }, in_words(at, &zone));
                    return Ok(Done {
                        output: json!({ "until": until }),
                        waiting: json!({ "kind": "wait", "until": until, "reason": words, "requestId": null }),
                        until: Some(until.clone()),
                        ..plain_here("waiting", Some(words.clone()))
                    });
                }
                let at = ctx.now() + (seconds * 1000.0) as i64;
                let until = iso_ms(at);
                let when = in_words(at, &window_zone(ctx, &run.record, &run.pinned).await?);
                return Ok(Done { waiting: json!({ "kind": "wait", "until": until, "reason": format!("Waiting until {when}."), "requestId": null }), ..plain_here("waiting", Some(format!("Waits until {when}."))) });
            }
            if waits_in_place(step) {
                return wait_for(run, step).await;
            }
            let base = plain_here("done", Some("No wait.".to_owned()));
            Ok(match branches_of(step).first() {
                Some(first) => Done { branch: s(first, "id").map(str::to_owned), next: next_of(first).map(str::to_owned), ..base },
                None => base,
            })
        }
        "drip" => drip(run, step).await,
        "approval" => approval(run, step).await,
        "interactive" => interactive(run, step).await,
        "goal" => Ok(goal(run, step)),
        "loop" => Ok(loop_(run, step)),
        "formatter" => formatter(run, step).await,
        "if-else" => if_else(run, step).await,
        "split" | "ab-test" => Ok(split(run, step)),
        "router" => Ok(router(run, step)),
        "webhook" => webhook(run, step).await,
        "comment-reply" => comment_reply(run, step).await,
        "channel-window" => channel_window(run, step).await,
        "workflow" => {
            let targets = targets_of(ctx, &PlanRow::of(row), step.get("target")).await?;
            other_workflows(run, step, &targets).await
        }
        "goto" => Ok(Done { next: s(step, "target").map(str::to_owned), ..plain_here("done", None) }),
        "find-opportunity" => find_opportunity(run, step).await,
        "charge" => charge_step(run, step).await,
        "call" => call_step(run, step).await,
        "ai-call" => ai_call_step(run, step).await,
        "app-action" => app_action(ctx, row, step, &run.values).await,
        "phone-menu" => {
            let Some(visit) = menu_visit(row, &run.pinned.definition) else {
                return Ok(plain_here("skipped", Some("Only a run a phone menu choice started can send its call on.".to_owned())));
            };
            let lost = lacked_right(ctx, &Scope { account_id: row.account_id.clone(), sub_account_id: Some(row.sub_account_id.clone()) }, step, false).await?;
            if let Some(lost) = lost {
                return Ok(plain_here("skipped", Some(format!("The workflow may no longer {}.", right_words(&lost.0, lost.1)))));
            }
            let option = step.get("transferTo").and_then(|t| t.get("option")).cloned().unwrap_or(Value::Null);
            let input = with_key(visit, "option", option);
            match ctx.tools().call("calls.fallback", input.clone()).await? {
                CallResult::Ok { data, .. } => Ok(Done { input, output: data, ..plain_here("done", None) }),
                CallResult::Err(error) => Ok(Done { input, ..plain_here("skipped", Some(error.message)) }),
            }
        }
        "find-create" => find_create(ctx, row.record_id.as_deref(), step, &*run.values).await,
        "notify" => notify(run, step).await,
        "ai" => ai_step(run, step).await,
        "code" => code_step(run, step).await,
        other => Ok(plain_here("skipped", Some(format!("A {other} step does not run here yet; the Enrollment went on.")))),
    }
}

async fn notify(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let ctx = &run.ctx;
    let row = &run.row;
    let record = &run.record;
    let next = next_of(step);
    let mut ids: Vec<String> = Vec::new();
    let mut add = |id: &str| {
        if !ids.iter().any(|i| i == id) {
            ids.push(id.to_owned());
        }
    };
    for to in step.get("to").and_then(Value::as_array).cloned().unwrap_or_default() {
        match &to {
            Value::String(t) if t == "owner" => {
                if let Some(Value::String(owner)) = record.get("ownerId") {
                    add(owner);
                }
            }
            Value::String(t) if t == "followers" => {
                for id in record.get("followerIds").and_then(Value::as_array).cloned().unwrap_or_default() {
                    if let Value::String(id) = id {
                        add(&id);
                    }
                }
            }
            other => add(&crate::js::string(other.get("userId"))),
        }
    }
    let db = db_of(ctx)?;
    let place = Place { sub_account_id: row.sub_account_id.clone(), account_id: row.account_id.clone() };
    let found = match &row.record_id {
        None => None,
        Some(record_id) => find_records(db, &place, std::slice::from_ref(record_id), false).await?.get(record_id).cloned(),
    };
    let mut user_ids: Vec<String> = Vec::new();
    let mut left: Vec<String> = Vec::new();
    for id in &ids {
        let user = user_in_sub_account(db, &place, id).await?;
        if !user.ok {
            left.push(format!("{} is no longer a User of this Sub-account", if user.name.is_empty() { id.as_str() } else { user.name.as_str() }));
        } else if let Some(found) = &found
            && !user_sees_record(db, &place, id, found.owner_id.as_deref(), &found.follower_ids).await?
        {
            left.push(format!("{} cannot see this Record", user.name));
        } else {
            user_ids.push(id.clone());
        }
    }
    let why = if left.is_empty() { None } else { Some(format!("Not notified: {}.", left.join("; "))) };
    if user_ids.is_empty() {
        return Ok(plain(next, "skipped", Some(why.unwrap_or_else(|| "Nobody to notify: the Record has no owner or followers.".to_owned()))));
    }
    let mut shown: Vec<(String, Vec<String>, String, String)> = Vec::new();
    for id in &user_ids {
        let reader = reader_as(ctx, Principal::new(PrincipalKind::User, id.clone()), "notifications.list").await?;
        let hides: Arc<dyn Fn(&str) -> bool + Send + Sync> = match &reader {
            None => Arc::new(|_: &str| true),
            Some(reader) => merge_fields_hidden_from(reader, row).await?,
        };
        let values = run.values.clone();
        let theirs = move |name: &str, spot: Option<&MergeSpot>| -> Option<Value> { if hides(name) { None } else { values(name, spot) } };
        let title = render(s(step, "title").unwrap_or(""), &theirs, false);
        let body = render(s(step, "body").unwrap_or(""), &theirs, false);
        let key = stringify(&json!([title, body]));
        match shown.iter_mut().find(|(k, ..)| *k == key) {
            Some(same) => same.1.push(id.clone()),
            None => shown.push((key, vec![id.clone()], title, body)),
        }
    }
    let inputs: Vec<Value> = shown
        .iter()
        .map(|(_, ids, title, body)| {
            let mut input = Map::new();
            input.insert("userIds".into(), json!(ids));
            input.insert("kind".into(), json!("workflow"));
            input.insert("title".into(), json!(title));
            input.insert("body".into(), json!(body));
            if let Some(record_id) = &row.record_id {
                input.insert("recordId".into(), json!(record_id));
            }
            if step.get("sms") == Some(&Value::Bool(true)) {
                input.insert("sms".into(), Value::Bool(true));
            }
            Value::Object(input)
        })
        .collect();
    if inputs.len() == 1 {
        let only = inputs[0].clone();
        let output = act(ctx, "notifications.send", only.clone(), id_of(step), None, None).await?;
        return Ok(Done { input: only, output, ..plain(next, "done", why) });
    }
    let mut sent: Vec<Value> = Vec::new();
    for input in &inputs {
        let first = input.get("userIds").and_then(|u| u.get(0)).and_then(Value::as_str).unwrap_or("");
        let out = act(ctx, "notifications.send", input.clone(), &format!("{}.{first}", id_of(step)), None, None).await?;
        if let Some(list) = out.get("notifications").and_then(Value::as_array) {
            sent.extend(list.iter().cloned());
        }
    }
    let order = |n: &Value| -> i64 {
        let user = n.get("userId").and_then(Value::as_str).unwrap_or("");
        user_ids.iter().position(|u| u == user).map_or(-1, |p| p as i64)
    };
    sent.sort_by_key(order);
    Ok(Done { input: Value::Array(inputs), output: json!({ "notifications": sent }), ..plain(next, "done", why) })
}

async fn code_step(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let ctx = &run.ctx;
    let row = &run.row;
    let next = next_of(step);
    let inputs = render_deep(step.get("inputs").unwrap_or(&Value::Null), &*run.values);
    let ask: AskPerson = {
        let ctx = ctx.clone();
        let row = row.clone();
        let step = step.clone();
        Arc::new(move |reason: String| {
            let ctx = ctx.clone();
            let row = row.clone();
            let step = step.clone();
            Box::pin(async move { ask_person(&ctx, &row, &step, "send-outside-limit", &reason).await })
        })
    };
    let options = CodeOptions {
        only_record: if row.test { Some(row.record_id.clone()) } else { None },
        record: row.record_id.clone().map(|id| (id, Place { account_id: row.account_id.clone(), sub_account_id: row.sub_account_id.clone() })),
        ask: Some(ask),
    };
    let scope = Scope { account_id: row.account_id.clone(), sub_account_id: run.pinned.sub_account_id.clone() };
    let (outputs, error, printed) = match run_code_step(ctx, &scope, step, inputs.as_object().cloned().unwrap_or_default(), options).await {
        Ok(outcome) => (if outcome.run.ok { outcome.run.outputs.map(Value::Object).unwrap_or(Value::Null) } else { Value::Null }, outcome.run.error, outcome.run.printed),
        Err(error) => {
            let Some(failed) = CodeStepError::of(&error) else { return Err(error) };
            if failed.wallet_refused.is_some() {
                return Ok(wallet_wait(id_of(step), &failed.message, timed_now()));
            }
            (Value::Null, Some(failed.message), Vec::new())
        }
    };
    let branches = branches_of(step);
    let branch_for = |id: &str, at: usize| -> Option<Value> { branches.iter().find(|b| s(b, "id") == Some(id)).or_else(|| branches.get(at)).cloned() };
    if let Some(error) = error {
        let failure = branch_for("failure", 1);
        let base = Done { input: inputs, printed: Some(printed), ..plain(next, if failure.is_some() { "branched" } else { "failed" }, Some(error)) };
        return Ok(match failure {
            Some(failure) => Done { branch: s(&failure, "id").map(str::to_owned), next: next_of(&failure).map(str::to_owned), ..base },
            None => Done { engine_branch: Some(HELD.on.to_owned()), ..base },
        });
    }
    let success = branch_for("success", 0);
    let base = Done { input: inputs, output: outputs, printed: Some(printed), ..plain(next, if success.is_some() { "branched" } else { "done" }, None) };
    Ok(match success {
        Some(success) => Done { branch: s(&success, "id").map(str::to_owned), next: next_of(&success).map(str::to_owned), ..base },
        None => Done { engine_branch: Some(HELD.on.to_owned()), ..base },
    })
}

async fn perform(run: &StepRun, step: &Value, plan: Plan) -> Result<Done, Error> {
    let ctx = &run.ctx;
    let row = &run.row;
    let next = next_of(step);
    let kind = kind_of(step);
    let windowed = if kind == "invoice" || (kind == "tool" && s(step, "tool").is_some_and(|t| SENDING_TOOLS.contains(&t))) {
        run.pinned.windows.as_ref().is_some_and(|w| w.contains(&window_id(id_of(step))))
    } else {
        SENDING_KINDS.contains(&kind) && pays_wallet(step)
    };
    if windowed && let Some(shut) = window_wait(ctx, row, &run.pinned, &run.record, step, Done::default()).await? {
        return Ok(shut);
    }
    let (calls, removes, done) = match plan {
        Plan::Skip(skip) => return Ok(plain(next, "skipped", Some(skip))),
        Plan::Calls { calls, removes, done } => (calls, removes, done),
    };
    hold_removals(ctx, row, step, removes.unwrap_or(0)).await?;
    let (answers, made): (Vec<Value>, Vec<(String, Value)>) = if row.test {
        let work_calls = calls.clone();
        let out = ctx
            .services
            .outside(
                Box::new(move |caller| {
                    Box::pin(async move {
                        let mut answers: Vec<Value> = Vec::new();
                        let mut made: Vec<Value> = Vec::new();
                        for call in &work_calls {
                            let input = match &call.after {
                                Some(after) => after(&answers),
                                None => call.input.clone(),
                            };
                            made.push(json!({ "tool": call.tool, "input": input }));
                            let options = NestedCallOptions {
                                key: Some(call.key.clone()),
                                as_own_action: true,
                                visitor_field_keys: call.visitor_keys.clone().filter(|k| !k.is_empty()),
                                ..NestedCallOptions::default()
                            };
                            let result = caller.call_with(&call.tool, input, options).await?;
                            answers.push(data_of(result)?);
                        }
                        Ok(json!({ "answers": answers, "calls": made }))
                    })
                }),
                Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) }),
            )
            .await?;
        let answers = out.get("answers").and_then(Value::as_array).cloned().unwrap_or_default();
        let made = out
            .get("calls")
            .and_then(Value::as_array)
            .map(|l| l.iter().map(|c| (s(c, "tool").unwrap_or("").to_owned(), c.get("input").cloned().unwrap_or(Value::Null))).collect())
            .unwrap_or_default();
        (answers, made)
    } else {
        let mut answers: Vec<Value> = Vec::new();
        let mut made: Vec<(String, Value)> = Vec::new();
        for call in &calls {
            let input = match &call.after {
                Some(after) => after(&answers),
                None => call.input.clone(),
            };
            made.push((call.tool.clone(), input.clone()));
            answers.push(act(ctx, &call.tool, input, &call.key, None, call.visitor_keys.as_deref()).await?);
        }
        (answers, made)
    };
    let logged: Vec<Value> = answers
        .iter()
        .enumerate()
        .map(|(n, answer)| match calls.get(n).and_then(|c| c.kept.clone()) {
            Some(kept) => kept(answer),
            None => answer.clone(),
        })
        .collect();
    let finished = match done {
        Some(done) => done(logged).await?,
        None => Done { input: one_or_all(calls.iter().map(|c| c.input.clone()).collect()), output: one_or_all(logged), ..plain(next, "done", None) },
    };
    Ok(if row.test { Done { calls: Some(made), ..finished } } else { finished })
}

async fn charge_step(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let ctx = &run.ctx;
    let row = &run.row;
    let branches = branches_of(step);
    let branch = |id: &str, at: usize| -> Option<Value> { branches.iter().find(|b| s(b, "id") == Some(id)).or_else(|| branches.get(at)).cloned() };
    let replaces: Option<usize> = if run.check { waiting_at(&run.log, id_of(step)) } else { None };
    let ended = |id: &str, at: usize, reason: Option<String>, input: Value, output: Value| -> Done {
        let taken = branch(id, at);
        Done {
            outcome: "branched".to_owned(),
            reason,
            branch: taken.as_ref().and_then(|t| s(t, "id")).map(str::to_owned),
            input,
            output,
            next: taken.as_ref().and_then(next_of).map(str::to_owned),
            replaces: replaces.map(|r| r as i64),
            ..Done::default()
        }
    };
    let settling = |payment_id: &str, until: f64, input: Value| -> Done {
        let reason = "Waiting for the payment provider to confirm the charge.";
        let at = iso_ms(until as i64);
        Done {
            outcome: "waiting".to_owned(),
            reason: Some(reason.to_owned()),
            input,
            output: json!({ "paymentId": payment_id, "until": at }),
            next: Some(id_of(step).to_owned()),
            waiting: json!({ "kind": "provider", "until": at, "reason": reason, "requestId": null }),
            engine_branch: Some(HELD.wait.to_owned()),
            until: Some(at),
            replaces: replaces.map(|r| r as i64),
            ..Done::default()
        }
    };
    if run.check {
        let entry = replaces.and_then(|r| run.log.get(r));
        let state = entry.and_then(|e| e.get("output")).filter(|o| o.is_object() || o.is_array()).cloned().unwrap_or(json!({}));
        let entry_input = entry.and_then(|e| e.get("input")).cloned().unwrap_or(Value::Null);
        let Some(payment_id) = s(&state, "paymentId").map(str::to_owned) else {
            return Ok(ended("unknown", 2, Some("The provider has not confirmed the charge.".to_owned()), entry_input, Value::Null));
        };
        match state.get("settled").and_then(Value::as_str) {
            Some("succeeded") => return Ok(ended("paid", 0, Some("The provider confirmed the charge.".to_owned()), entry_input, json!({ "paymentId": payment_id, "status": "succeeded" }))),
            Some("failed") => {
                let reason = s(&state, "reason").unwrap_or("The charge failed.").to_owned();
                return Ok(ended("failed", 1, Some(reason), entry_input, json!({ "paymentId": payment_id, "status": "failed" })));
            }
            _ => {}
        }
        let until = match state.get("until") {
            Some(Value::String(u)) => date_parse(u).map_or(f64::NAN, |ms| ms as f64),
            _ => 0.0,
        };
        if (ctx.now() as f64) >= until {
            return Ok(ended("unknown", 2, Some("The provider has not confirmed the charge yet.".to_owned()), entry_input, json!({ "paymentId": payment_id, "status": "processing" })));
        }
        return Ok(settling(&payment_id, until, entry_input));
    }
    let amount_spec = step.get("amount").cloned().unwrap_or(Value::Null);
    let amount = if let Some(field) = amount_spec.get("field") {
        let field = crate::js::string(Some(field));
        let held = crate::js::number((run.values)(&format!("record.fields.{field}"), None).as_ref());
        if !held.is_finite() || held <= 0.0 {
            return Ok(ended("failed", 1, Some(format!("The field {field} holds no amount to charge.")), Value::Null, Value::Null));
        }
        json!({ "amountMicros": num_value((held * 1_000_000.0).round()), "currency": amount_spec.get("currency").cloned().unwrap_or(Value::Null) })
    } else {
        json!({ "amountMicros": amount_spec.get("amountMicros").cloned().unwrap_or(Value::Null), "currency": amount_spec.get("currency").filter(|c| !c.is_null()).cloned().unwrap_or(json!("USD")) })
    };
    let mut input = Map::new();
    input.insert("contactId".into(), opt(&row.record_id));
    input.insert("amount".into(), amount);
    if let Some(description) = step.get("description") {
        input.insert("description".into(), json!(render(description.as_str().unwrap_or(""), &*run.values, false)));
    }
    let input = Value::Object(input);
    let result = ctx.tools().call_with("payments.cards.charge", input.clone(), NestedCallOptions { key: Some(id_of(step).to_owned()), as_own_action: true, ..NestedCallOptions::default() }).await?;
    let error = match result {
        CallResult::Ok { data, .. } => {
            match data.get("status").and_then(Value::as_str) {
                Some("succeeded") => return Ok(ended("paid", 0, None, input, data)),
                Some("failed") => return Ok(ended("failed", 1, Some("The charge failed.".to_owned()), input, data)),
                _ => {}
            }
            if let Some(Value::String(payment_id)) = data.get("id") {
                let until = ctx.now() + CHARGE_SETTLE_MS;
                return Ok(Done { output: json!({ "paymentId": payment_id, "until": iso_ms(until), "payment": data }), ..settling(payment_id, until as f64, input) });
            }
            return Ok(ended("unknown", 2, Some("The provider has not confirmed the charge yet.".to_owned()), input, data));
        }
        CallResult::Err(error) => error,
    };
    if error.code == ErrorCode::InvalidInput {
        let no_card = error.fields.clone().unwrap_or_default().iter().any(|f| f.path == "contactId");
        let reason = if no_card { "The Contact has no saved payment method.".to_owned() } else { error.message.clone() };
        return Ok(ended("failed", 1, Some(reason), input, Value::Null));
    }
    let message = error.message.clone();
    data_of(CallResult::Err(error))?;
    Ok(ended("failed", 1, Some(message), input, Value::Null))
}

fn replaced(at: Option<usize>) -> Option<i64> {
    at.map(|a| a as i64)
}

async fn call_step(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let ctx = &run.ctx;
    let row = &run.row;
    let replaces = if run.check { waiting_at(&run.log, id_of(step)) } else { None };
    let entry = replaces.and_then(|r| run.log.get(r)).cloned();
    let state = entry.as_ref().and_then(|e| e.get("output")).filter(|o| o.is_object() || o.is_array()).cloned().unwrap_or(json!({}));
    let entry_input = entry.as_ref().and_then(|e| e.get("input")).cloned().unwrap_or(Value::Null);
    let entry_output = entry.as_ref().and_then(|e| e.get("output")).cloned().unwrap_or(Value::Null);
    let branches = branches_of(step);
    let taking = |id: &str, reason: Option<String>| -> Done {
        let taken = branches.iter().find(|b| s(b, "id") == Some(id));
        Done {
            outcome: if taken.is_some() { "branched" } else { "done" }.to_owned(),
            reason,
            branch: taken.and_then(|t| s(t, "id")).map(str::to_owned),
            input: entry_input.clone(),
            output: entry_output.clone(),
            next: taken.and_then(next_of).map(str::to_owned),
            replaces: replaced(replaces),
            ..Done::default()
        }
    };
    let waiting = |input: Value, output: Value, until: String| -> Done {
        let reason = "Waiting for the call to be answered or to end.";
        Done {
            outcome: "waiting".to_owned(),
            reason: Some(reason.to_owned()),
            input,
            output: with_key(output, "until", json!(until)),
            next: Some(id_of(step).to_owned()),
            waiting: json!({ "kind": "provider", "until": until, "reason": reason, "requestId": null }),
            engine_branch: Some(HELD.wait.to_owned()),
            until: Some(until),
            replaces: replaced(replaces),
            ..Done::default()
        }
    };
    if state.get("callId").is_some_and(Value::is_string) {
        if let Some(Value::String(result)) = state.get("result") {
            return Ok(taking(result, None));
        }
        let until = match state.get("until") {
            Some(Value::String(u)) => u.clone(),
            _ => iso_ms(0),
        };
        if date_parse(&until).is_some_and(|u| ctx.now() >= u) {
            return Ok(taking("no-answer", Some("The call had no answer in time.".to_owned())));
        }
        return Ok(waiting(entry_input.clone(), state.clone(), until));
    }
    let ring_first = step.get("ringFirst").cloned().unwrap_or(Value::Null);
    let user: Option<String> = if ring_first == json!("owner") {
        run.record.get("ownerId").and_then(Value::as_str).map(str::to_owned)
    } else {
        ring_first.get("userId").and_then(Value::as_str).map(str::to_owned)
    };
    let Some(user) = user else {
        return Ok(Done { outcome: "skipped".to_owned(), branch: None, next: None, stops: Some(true), ..taking("user-no-answer", Some("The Record has no owner to ring first, so nobody was called.".to_owned())) });
    };
    let input = json!({
        "contactId": row.record_id,
        "channelAccountId": step.get("channelAccountId").cloned().unwrap_or(Value::Null),
        "ringFirst": user,
        "detectVoicemail": step.get("detectVoicemail").cloned().unwrap_or(Value::Null),
        "purpose": if run.pinned.type_.is_empty() { "marketing".to_owned() } else { run.pinned.type_.clone() },
    });
    let at = Done { replaces: replaced(replaces), ..Done::default() };
    if let Some(shut) = window_wait(ctx, row, &run.pinned, &run.record, step, at).await? {
        return Ok(shut);
    }
    let output = act(ctx, "calls.start", input.clone(), &format!("{}.0", id_of(step)), None, None).await?;
    if let Some(unsent) = not_acted(&output) {
        if unsent.wallet {
            return Ok(Done { replaces: replaced(replaces), ..wallet_wait(id_of(step), &unsent.reason, timed_now()) });
        }
        return Ok(Done { outcome: "skipped".to_owned(), reason: Some(unsent.reason), input, output, stops: Some(true), replaces: replaced(replaces), ..Done::default() });
    }
    let call_id = output.get("id").and_then(Value::as_str).map(str::to_owned);
    let until = iso_ms(ctx.now() + CALL_OUTCOME_MS);
    Ok(waiting(input, json!({ "callId": call_id, "call": output }), until))
}

fn warned(state: &Value) -> Option<Vec<String>> {
    let list: Vec<String> = state.get("warnings").and_then(Value::as_array).map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    if list.is_empty() { None } else { Some(list) }
}

fn ai_outcome(call_id: Value, outcome: &str, seconds: Value, booking_id: Value, fields_updated: Value, summary: Value, log_entry_id: Value, warnings: Option<Vec<String>>) -> Value {
    let mut out = object(vec![
        ("callId", call_id),
        ("outcome", json!(outcome)),
        ("seconds", seconds),
        ("bookingId", booking_id),
        ("fieldsUpdated", fields_updated),
        ("summary", summary),
        ("logEntryId", log_entry_id),
    ]);
    if let Some(warnings) = warnings {
        out = with_key(out, "warnings", json!(warnings));
    }
    out
}

async fn ai_call_step(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let ctx = &run.ctx;
    let row = &run.row;
    let replaces = if run.check { waiting_at(&run.log, id_of(step)) } else { None };
    let entry = replaces.and_then(|r| run.log.get(r)).cloned();
    let state = entry.as_ref().and_then(|e| e.get("output")).filter(|o| o.is_object() || o.is_array()).cloned().unwrap_or(json!({}));
    let entry_input = entry.as_ref().and_then(|e| e.get("input")).cloned().unwrap_or(Value::Null);
    let branches = branches_of(step);
    let taking = |id: &str, reason: Option<String>, input: Value, output: Value| -> Done {
        let taken = branches.iter().find(|b| s(b, "id") == Some(id));
        Done {
            outcome: if taken.is_some() { "branched" } else { "done" }.to_owned(),
            reason,
            branch: taken.and_then(|t| s(t, "id")).map(str::to_owned),
            input,
            output,
            next: taken.and_then(next_of).map(str::to_owned),
            replaces: replaced(replaces),
            ..Done::default()
        }
    };
    if let Some(Value::String(call_id)) = state.get("callId") {
        let call_id = call_id.clone();
        if let Some(Value::String(result)) = state.get("result") {
            let did = if result == "answered" {
                match ctx
                    .tools()
                    .call_with("live-ai-agents.calls.outcome", json!({ "callId": call_id }), NestedCallOptions { key: Some(format!("{}.1", id_of(step))), as_own_action: true, ..NestedCallOptions::default() })
                    .await?
                {
                    CallResult::Ok { data, .. } => Some(data),
                    CallResult::Err(_) => None,
                }
            } else {
                None
            };
            let pick = |key: &str, empty: Value| did.as_ref().and_then(|d| d.get(key)).filter(|v| !v.is_null()).cloned().unwrap_or(empty);
            let seconds = state.get("seconds").filter(|v| v.is_number()).cloned().unwrap_or(json!(0));
            let output = ai_outcome(json!(call_id), result, seconds, pick("bookingId", Value::Null), pick("fieldsUpdated", json!([])), pick("summary", Value::Null), pick("logEntryId", Value::Null), warned(&state));
            return Ok(taking(result, None, entry_input.clone(), output));
        }
        let until = match state.get("until") {
            Some(Value::String(u)) => u.clone(),
            _ => iso_ms(0),
        };
        if date_parse(&until).is_some_and(|u| ctx.now() >= u) {
            let output = ai_outcome(json!(call_id), "no-answer", json!(0), Value::Null, json!([]), Value::Null, Value::Null, warned(&state));
            return Ok(taking("no-answer", Some("The call had not ended in time.".to_owned()), entry_input.clone(), output));
        }
        let reason = "Waiting for the AI call to end.";
        return Ok(Done {
            outcome: "waiting".to_owned(),
            reason: Some(reason.to_owned()),
            input: entry_input.clone(),
            output: state.clone(),
            next: Some(id_of(step).to_owned()),
            waiting: json!({ "kind": "provider", "until": until, "reason": reason, "requestId": null }),
            engine_branch: Some(HELD.wait.to_owned()),
            until: Some(until),
            replaces: replaced(replaces),
            ..Done::default()
        });
    }
    let none = |outcome: &str| ai_outcome(Value::Null, outcome, json!(0), Value::Null, json!([]), Value::Null, Value::Null, None);
    let (Some(record_id), true) = (&row.record_id, row.record_kind.as_deref() == Some("contact")) else {
        return Ok(Done { outcome: "skipped".to_owned(), stops: Some(true), ..taking("failed", Some("An AI call calls a Contact, and this run has none.".to_owned()), Value::Null, none("failed")) });
    };
    let purpose = if run.pinned.type_.is_empty() { "marketing".to_owned() } else { run.pinned.type_.clone() };
    let mut input = Map::new();
    input.insert("id".into(), step.get("agentId").cloned().unwrap_or(Value::Null));
    input.insert("contactIds".into(), json!([record_id]));
    input.insert("channel".into(), json!("call"));
    input.insert("purpose".into(), json!(purpose));
    if let Some(channel_account_id) = step.get("channelAccountId") {
        input.insert("channelAccountId".into(), channel_account_id.clone());
    }
    let input = Value::Object(input);
    if let Some(shut) = window_shut(ctx, row, &run.pinned, &run.record).await? {
        return Ok(taking("outside-hours", Some(shut.reason), input, none("outside-hours")));
    }
    let output = act(ctx, "live-ai-agents.outbound.start", input.clone(), &format!("{}.0", id_of(step)), None, None).await?;
    let call_id = output.get("started").and_then(|s| s.get(0)).and_then(|s| s.get("callId")).and_then(Value::as_str).map(str::to_owned);
    let Some(call_id) = call_id else {
        let why = output.get("skipped").and_then(|s| s.get(0)).and_then(|s| s.get("reason")).and_then(Value::as_str).unwrap_or("The agent did not call.").to_owned();
        if why.starts_with("wallet-empty") {
            return Ok(Done { replaces: replaced(replaces), ..wallet_wait(id_of(step), &why, timed_now()) });
        }
        if why.starts_with("outside-hours") {
            return Ok(taking("outside-hours", Some(why), input, none("outside-hours")));
        }
        return Ok(taking("failed", Some(why), input, none("failed")));
    };
    let until = iso_ms(ctx.now() + CALL_OUTCOME_MS);
    let reason = "Waiting for the AI call to end.";
    let warnings: Vec<Value> = output.get("warnings").and_then(Value::as_array).map(|l| l.iter().map(|w| w.get("warning").cloned().unwrap_or(Value::Null)).collect()).unwrap_or_default();
    let mut out = object(vec![("callId", json!(call_id)), ("until", json!(until))]);
    if !warnings.is_empty() {
        out = with_key(out, "warnings", Value::Array(warnings));
    }
    Ok(Done {
        outcome: "waiting".to_owned(),
        reason: Some(reason.to_owned()),
        input,
        output: out,
        next: Some(id_of(step).to_owned()),
        waiting: json!({ "kind": "provider", "until": until, "reason": reason, "requestId": null }),
        engine_branch: Some(HELD.wait.to_owned()),
        until: Some(until),
        replaces: replaced(replaces),
        ..Done::default()
    })
}

async fn app_action(ctx: &Ctx, row: &EnrollmentRow, step: &Value, values: &Values) -> Result<Done, Error> {
    let next = next_of(step);
    let app_id = s(step, "appId").unwrap_or("").to_owned();
    let action_key = s(step, "action").unwrap_or("").to_owned();
    let ended = |outcome: &str, reason: Option<String>, input: Value, output: Value| -> Done { Done { input, output, ..plain(next, outcome, reason) } };
    let app = match ctx.tools().call("apps.get", json!({ "id": app_id })).await? {
        CallResult::Ok { data, .. } => Some(data),
        CallResult::Err(_) => None,
    };
    let name = app.as_ref().and_then(|a| a.get("name")).and_then(Value::as_str).unwrap_or("The App").to_owned();
    let failed = |reason: String, input: Value| -> Done {
        let data = json!({
            "appId": app_id,
            "action": action_key,
            "attention": {
                "key": format!("workflow-app-action:{app_id}"),
                "kind": "workflow-app-action-failed",
                "title": format!("{name}'s workflow action failed"),
                "detail": format!("{reason} Steps that call it fail until it works again."),
                "about": { "kind": "app", "id": app_id },
                "fix": { "label": format!("Check {name}"), "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), "settings/apps") },
                "right": { "module": MODULE, "action": "edit" },
            },
        });
        ctx.activity.event(BusinessEventInput::new("workflows.app-action.failed", data.as_object().cloned().unwrap_or_default()));
        ended("failed", Some(reason), input, Value::Null)
    };
    let Some(app) = app.filter(|a| s(a, "status") == Some("active")) else {
        return Ok(Done { setup: true, ..ended("failed", Some(format!("{name} is no longer installed here, so its action {action_key} cannot run.")), Value::Null, Value::Null) });
    };
    let db = db_of(ctx)?;
    let rows = db
        .query(
            "SELECT actions, signing_secret_id FROM workflow_app_steps WHERE sub_account_id = $1 AND account_id = $2 AND app_id = $3",
            &[Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&app_id)],
        )
        .await?;
    let registered = rows.first();
    let actions = registered.map(|r| r.value("actions")).unwrap_or(Value::Null);
    let action = actions.as_array().and_then(|l| l.iter().find(|a| s(a, "key") == Some(action_key.as_str()))).cloned();
    let (Some(registered), Some(action)) = (registered, action) else {
        return Ok(failed(format!("{name} no longer offers the action {action_key}."), Value::Null));
    };
    let Some(url) = s(&action, "url").map(str::to_owned) else {
        return Ok(failed(format!("{name} no longer offers the action {action_key}."), Value::Null));
    };
    let Some(record_kind) = &row.record_kind else {
        return Ok(failed(format!("{name}'s action acts on a Record, and this run has none."), Value::Null));
    };
    let module = kind_spec(record_kind).module.clone();
    let scopes: Vec<String> = app.get("scopes").and_then(Value::as_array).map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    if !scopes.contains(&format!("{module}.view")) {
        return Ok(failed(format!("{name}'s scopes do not include {module}.view, so it is sent nothing of this Record."), Value::Null));
    }
    let allowed: Vec<String> = action.get("fields").and_then(Value::as_array).map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    let mut fields = Map::new();
    if let Some(Value::Object(asked)) = step.get("fields") {
        for (key, value) in asked {
            if allowed.contains(key) {
                fields.insert(key.clone(), render_deep(value, &**values));
            }
        }
    }
    let fields = Value::Object(fields);
    let body = stringify(&json!({ "action": action_key, "recordId": row.record_id, "fields": fields }));
    let secret = match registered.str("signing_secret_id") {
        None => None,
        Some(secret_id) => secrets::get(db, &secret_id, APP_ACTION_SIGNING).await?,
    };
    let Some(secret) = secret else {
        return Ok(failed(format!("{name}'s signing secret is missing, so its action cannot be called."), Value::Null));
    };
    let Some(network) = network() else {
        return Ok(failed("App actions cannot reach the internet here.".to_owned(), Value::Null));
    };
    let id = match &ctx.operation_id {
        None => new_id(),
        Some(operation_id) => derived_id(&["workflows.app-action", &operation_token(&ctx.tenant, operation_id)]),
    };
    let timestamp = (ctx.now() / 1000).to_string();
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_bytes()).map_err(|_| Error::other("hmac takes any key"))?;
    mac.update(format!("{id}.{timestamp}.{body}").as_bytes());
    let signature = format!("v1,{}", STANDARD.encode(mac.finalize().into_bytes()));
    let work_url = url.clone();
    let outcome = ctx
        .services
        .outside(
            Box::new(move |_caller| {
                Box::pin(async move {
                    let host = whatwg_url(&work_url).map(|u| u.hostname).ok_or_else(|| Error::other("Invalid URL"))?;
                    let reach = Reach { network, allow_hosts: [host].into_iter().collect(), blocked: Vec::new(), max_response_bytes: APP_ACTION_ANSWER_BYTES, timeout_ms: Some(APP_ACTION_TIMEOUT_MS), stopped: None };
                    let request = FetchRequest {
                        url: work_url,
                        method: "POST".to_owned(),
                        headers: vec![
                            ("content-type".to_owned(), "application/json".to_owned()),
                            ("webhook-id".to_owned(), id),
                            ("webhook-timestamp".to_owned(), timestamp),
                            ("webhook-signature".to_owned(), signature),
                        ],
                        body: Some(body.into_bytes()),
                    };
                    let answer = reach_out(&reach, request).await.map_err(|e| Error::other(e.message()))?;
                    Ok(json!({ "status": answer.status, "body": STANDARD.encode(&answer.body) }))
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::ChecksFirst) }),
        )
        .await;
    let answer = match outcome {
        Ok(answer) => answer,
        Err(error) => {
            let action_name = s(&action, "name").unwrap_or(&action_key).to_owned();
            return Ok(failed(format!("{name}'s action {action_name} did not answer: {error}"), json!({ "fields": fields })));
        }
    };
    let status = answer.get("status").and_then(Value::as_u64).unwrap_or(0);
    let bytes = answer.get("body").and_then(Value::as_str).and_then(|b| STANDARD.decode(b).ok()).unwrap_or_default();
    let text_body = String::from_utf8_lossy(&bytes).into_owned();
    let parsed: Value = if text_body.is_empty() { Value::Null } else { serde_json::from_str(&text_body).unwrap_or(Value::String(text_body.clone())) };
    if !(200..300).contains(&status) {
        let tail = match &parsed {
            Value::String(p) if !p.is_empty() => format!(": {}", units(p, 200)),
            _ => String::new(),
        };
        return Ok(failed(format!("{name} answered {status}{tail}."), json!({ "fields": fields })));
    }
    Ok(ended("done", None, json!({ "fields": fields }), json!({ "status": status, "body": parsed })))
}

async fn find_opportunity(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let next = next_of(step);
    let branches = step.get("branches").and_then(Value::as_array).cloned();
    let took = |found: bool, reason: Option<String>, input: Value, output: Value| -> Done {
        let base = Done { input, output, ..plain(next, "done", reason) };
        let list = branches.clone().unwrap_or_default();
        let branch = list.iter().find(|b| s(b, "id") == Some(if found { "found" } else { "none" })).or_else(|| list.get(if found { 0 } else { 1 }));
        match branch {
            Some(branch) => Done { outcome: "branched".to_owned(), branch: s(branch, "id").map(str::to_owned), next: next_of(branch).map(str::to_owned), ..base },
            None => Done { stops: if list.is_empty() { None } else { Some(true) }, ..base },
        }
    };
    let Some(contact_id) = step_contact(&run.ctx, &PlanRow::of(&run.row)).await? else {
        return Ok(took(false, Some("This run has no Contact, so no Opportunity was looked for.".to_owned()), Value::Null, Value::Null));
    };
    let mut input = Map::new();
    if let Some(pipeline_id) = step.get("pipelineId") {
        input.insert("pipelineId".into(), pipeline_id.clone());
    }
    if let Some(stage_id) = step.get("stageId") {
        input.insert("stageId".into(), stage_id.clone());
    }
    let status = s(step, "status").filter(|st| *st != "any");
    input.insert("filter".into(), opportunities_of(&contact_id, status));
    input.insert("limit".into(), json!(1));
    input.insert("count".into(), json!(false));
    let input = Value::Object(input);
    let listed = data_of(run.ctx.tools().call("opportunities.list", input.clone()).await?)?;
    match listed.get("opportunities").and_then(|o| o.get(0)) {
        Some(found) => Ok(took(true, None, input, kept_of(found))),
        None => Ok(took(false, Some("The Contact has no such Opportunity.".to_owned()), input, Value::Null)),
    }
}

struct Checked {
    log: Vec<Value>,
    outcome: String,
    output: Value,
    branch: String,
}

async fn send_check(ctx: &Ctx, log: Vec<Value>, step: &Value) -> Result<Checked, Error> {
    let at = log.iter().rposition(|entry| entry.get("stepId").and_then(Value::as_str) == Some(id_of(step)));
    let entry = at.map(|a| log[a].clone());
    let message_id = entry.as_ref().and_then(|e| e.get("messageId")).cloned();
    let Some(entry) = entry.filter(|e| s(e, "outcome") == Some("waiting") && !message_id.as_ref().is_some_and(Value::is_null)) else {
        let outcome = at.and_then(|a| s(&log[a], "outcome")).unwrap_or("done").to_owned();
        return Ok(Checked { log, outcome, output: Value::Null, branch: SEND_BRANCH.on.to_owned() });
    };
    let at = at.unwrap_or(0);
    let mut asked = Map::new();
    if let Some(id) = &message_id {
        asked.insert("id".into(), id.clone());
    }
    let message: Value = match ctx.tools().call("conversations.messages.get", Value::Object(asked)).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(_) => Value::Null,
    };
    let status: Option<String> = if kind_of(step) == "voicemail-drop" {
        message.get("call").and_then(|c| c.get("result")).and_then(Value::as_str).map(str::to_owned)
    } else {
        message.get("status").and_then(Value::as_str).map(str::to_owned)
    };
    let waited = s(&entry, "at").and_then(date_parse).map_or(f64::NAN, |at| (ctx.now() - at) as f64);
    let going = match (status.as_deref(), message_id.as_ref().and_then(Value::as_str)) {
        (Some("queued"), Some(id)) => dispatch_state(db_of(ctx)?, id).await?,
        _ => None,
    };
    let unknown = going.as_ref().is_some_and(|g| g.state == DispatchStateKind::Unknown || (g.state == DispatchStateKind::Sending && g.sending_seconds.unwrap_or(0.0) >= SEND_ANSWER_S));
    if status.as_deref() == Some("queued") && !unknown && waited < SEND_WAIT_MS {
        let branch = if waited < SEND_SOON_MS { SEND_BRANCH.sending } else { SEND_BRANCH.later };
        return Ok(Checked { log, outcome: "waiting".to_owned(), output: Value::Null, branch: branch.to_owned() });
    }
    let detail: Option<String> = if unknown {
        Some("Its outcome is unknown: it was handed to the provider, which has not said whether it went; it is looked up, never sent twice.".to_owned())
    } else {
        message.get("statusDetail").and_then(Value::as_str).map(str::to_owned)
    };
    let shown = if message.is_null() { entry.get("output").cloned().unwrap_or(Value::Null) } else { message.clone() };
    let not_sent = if kind_of(step) == "send" { not_sent_of(entry.get("input").unwrap_or(&Value::Null), &shown) } else { None };
    let kind = kind_of(step);
    let failed_like = matches!(status.as_deref(), Some("failed") | Some("undelivered"));
    let (outcome, reason): (&str, Option<String>) = if kind == "comment-reply" && failed_like {
        ("skipped", Some(detail.clone().unwrap_or_else(|| "The network refused the reply.".to_owned())))
    } else if kind == "voicemail-drop" && status.as_deref() == Some("failed") {
        ("skipped", Some(detail.clone().unwrap_or_else(|| "The carrier could not leave it.".to_owned())))
    } else if failed_like {
        let words = if status.as_deref() == Some("failed") { "failed" } else { "was not delivered" };
        ("failed", Some(detail.clone().unwrap_or_else(|| format!("The message {words}."))))
    } else if let Some(skipped) = status.as_deref().filter(|st| MESSAGE_SKIPS.contains(st)) {
        ("skipped", Some(detail.clone().unwrap_or_else(|| format!("The message was {skipped}."))))
    } else if status.as_deref() == Some("queued") {
        ("done", if unknown { detail.clone() } else { Some("Queued: the provider has not taken it yet.".to_owned()) })
    } else if message.is_null() {
        ("done", Some("Handed to the dispatcher; its outcome could not be read.".to_owned()))
    } else {
        ("done", None)
    };
    let said = match (&not_sent, outcome) {
        (Some(not_sent), "done") => Some([reason.clone(), Some(not_sent.clone())].into_iter().flatten().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ")),
        _ => reason,
    };
    let mut next = log.clone();
    let mut changed = entry.as_object().cloned().unwrap_or_default();
    changed.insert("at".into(), json!(iso_ms(ctx.now())));
    changed.insert("outcome".into(), json!(outcome));
    changed.insert("reason".into(), json!(said));
    changed.insert("output".into(), shown);
    next[at] = Value::Object(changed);
    Ok(Checked { log: next, outcome: outcome.to_owned(), output: message, branch: SEND_BRANCH.on.to_owned() })
}

async fn save(ctx: &Ctx, row: &EnrollmentRow, log: Vec<Value>, next: Option<String>, waiting: Value, out: Value, ended: Option<&str>) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    if !ctx.activity.recorded() && waiting.get("kind").and_then(Value::as_str) != Some("problem") {
        ctx.activity.keep();
    }
    let current: Option<String> = if !waiting.is_null() {
        match out.get("stepId") {
            Some(Value::String(step_id)) => Some(step_id.clone()),
            _ => next.clone(),
        }
    } else {
        next.clone()
    };
    let status = if ended.is_some() {
        "ended"
    } else if current.is_none() {
        "finished"
    } else {
        "active"
    };
    let place = [Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&row.id)];
    let mut values = place.to_vec();
    values.push(Param::json(&Value::Array(log.clone())));
    values.push(Param::from(if status == "ended" { None } else { current.clone() }));
    values.push(if waiting.is_null() { Param::from(None::<String>) } else { Param::json(&waiting) });
    values.push(Param::from(status));
    values.push(Param::from(ended.map(str::to_owned)));
    values.push(Param::from(row.current_step_id.clone()));
    let rows = db
        .query(
            "UPDATE workflow_enrollments e SET log = $4, current_step_id = $5, waiting_on = $6, status = $7,
            ended_at = CASE WHEN $7 <> 'active' THEN now() ELSE e.ended_at END, end_reason = coalesce($8, e.end_reason), row_version = row_version + 1
      WHERE e.sub_account_id = $1 AND e.account_id = $2 AND e.id = $3 AND e.status = 'active' AND e.current_step_id IS NOT DISTINCT FROM $9
     RETURNING e.id",
            &values,
        )
        .await?;
    if !rows.is_empty() {
        return Ok(out);
    }
    let now = db.query("SELECT log, status, current_step_id FROM workflow_enrollments WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &place).await?;
    let Some(theirs) = now.first() else { return Err(Error::other(format!("the Enrollment {} went missing while locked", row.id))) };
    let their_log = theirs.value("log").as_array().cloned().unwrap_or_default();
    let mut merged = log;
    merged.extend(their_log.into_iter().skip(row.log.len()));
    let mut written = place.to_vec();
    written.push(Param::json(&Value::Array(merged)));
    db.query("UPDATE workflow_enrollments SET log = $4, row_version = row_version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &written).await?;
    let skipped = out.get(STEP_CONTROL).and_then(|c| c.get("skipped")).cloned();
    let their_step = theirs.str("current_step_id");
    let mut control = match (theirs.string("status") == "active", their_step) {
        (true, Some(step)) => object(vec![("goto", json!(step))]),
        _ => json!({ "end": true }),
    };
    if out.get(STEP_CONTROL).is_some_and(|c| c.as_object().is_some_and(|c| c.contains_key("skipped"))) {
        control = with_key(control, "skipped", skipped.unwrap_or(Value::Null));
    }
    Ok(with_key(out, STEP_CONTROL, control))
}

pub fn tools() -> Vec<Tool> {
    let enrolled_output = || z::object([("enrolled", z::array(z::object([("workflowId", id()), ("triggerId", key()), ("recordId", id().nullable()), ("enrollmentId", id())])))]);
    let event_input = || {
        z::object([
            ("eventId", id()),
            ("type", z::string().min(1)),
            ("recordKind", z::string().nullable()),
            ("recordId", id().nullable()),
            ("data", z::record(z::string(), z::unknown())),
            ("activityId", id().nullable()),
            ("occurredAt", instant()),
        ])
    };
    let fire_tool = workflow_tool(Tool {
        name: "workflows.triggers.fire",
        title: "Start workflows from an event",
        description: "Starts every published workflow of the Sub-account whose trigger, options and filter take this event, once per event, at the trigger's first step. The engine hands it each event a live workflow listens for; only the platform calls it.",
        input: event_input(),
        output: enrolled_output(),
        tables: vec!["workflow_enrollments", "workflow_test_runs", "workflows", "workflow_versions"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("An Enrollment a trigger started is ended with workflows.enrollments.remove."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MODULE, action: RoleAction::View },
        platform_calls: vec![ERASURE_READ, ZONE_READ, WEBSITE_EVENT_READ],
        copy: CopyRule::not_applicable(NOT_COPIED),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": "tickets.opened", "recordKind": "ticket", "recordId": EXAMPLE_ID, "data": {}, "activityId": null, "occurredAt": "2026-11-06T09:00:00.000Z" })],
        handler: handler(fire),
        ..Tool::default()
    });
    let run_tool = workflow_tool(Tool {
        name: STEP_TOOL,
        title: "Run a workflow step",
        description: "Runs one step of an Enrollment through its module's tool, as the workflow, and writes the outcome to the Enrollment's log. The engine calls it for each step; only the workflow runs it.",
        calls: Some(Calls::Any),
        input: z::object([("enrollmentId", id()), ("stepId", key().nullable()), ("check", z::boolean().optional())]),
        output: z::object([
            ("enrollmentId", id()),
            ("stepId", key().nullable()),
            ("outcome", log_outcome()),
            ("output", z::unknown()),
            ("until", instant().optional()),
            (STEP_CONTROL, step_control().optional()),
        ]),
        tables: vec!["workflow_enrollments", "workflow_attention", "workflow_drip_batches"],
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::Workflow, PrincipalKind::WorkflowAiStep],
        permission: Permission { module: MODULE, action: RoleAction::View },
        includes: vec!["apps.get", "settings.get", "contacts.get", "calls.fallback", "affiliate-programs.hold", SEND_LIMIT_CHECK],
        spends: Some(Spends {
            estimate: Arc::new(|_input: &Value, _price| CostEstimate { amount_micros: 0, currency: "USD".to_owned(), description: "A code step run, metered by processor time and wall time".to_owned() }),
            reserve: None,
            when_refused: None,
            named: None,
        }),
        copy: CopyRule::not_applicable(NOT_COPIED),
        examples: vec![json!({ "enrollmentId": EXAMPLE_ID, "stepId": "s1" })],
        handler: handler(run),
        ..Tool::default()
    });
    let copy_contact_tool = workflow_tool(Tool {
        name: WORKFLOW_CONTACT_COPY,
        title: "Run an Account workflow Copy Contact step",
        description: "Copies the Contact enrolled in the published Account workflow into its fixed destination business and records the result on that Enrollment. Only the engine runs this step.",
        scope: ToolScope::Either,
        input: z::object([("enrollmentId", id()), ("stepId", key()), ("toSubAccountId", id())]),
        output: z::object([("enrollmentId", id()), ("stepId", key()), ("outcome", log_outcome()), ("output", z::unknown()), (STEP_CONTROL, step_control().optional())]),
        tables: vec!["workflow_enrollments", "workflow_attention"],
        calls: Some(Calls::Only(vec!["contacts.copy"])),
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::Workflow],
        permission: Permission { module: MODULE, action: RoleAction::View },
        copy: CopyRule::not_applicable(NOT_COPIED),
        examples: vec![json!({ "enrollmentId": EXAMPLE_ID, "stepId": "copy", "toSubAccountId": EXAMPLE_ID })],
        handler: handler(copy_contact),
        ..Tool::default()
    });
    let hook_tool = workflow_tool(Tool {
        name: HOOK_TOOL,
        title: "Start a workflow from its inbound webhook",
        description: "Starts the workflow whose inbound webhook took a request: as the workflow, it finds the Contact the trigger's mapping names (email or phone), adds one when the trigger may, and enrols it with the values the trigger keeps. The engine hands it each request its address took; only the workflow runs it.",
        input: event_input(),
        output: enrolled_output(),
        tables: vec!["workflow_enrollments"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("An Enrollment a trigger started is ended with workflows.enrollments.remove; a Contact it added is deleted with contacts.delete."),
        principals: vec![PrincipalKind::Workflow],
        permission: Permission { module: MODULE, action: RoleAction::View },
        copy: CopyRule::not_applicable(NOT_COPIED),
        examples: vec![json!({
            "eventId": EXAMPLE_ID,
            "type": HOOK_EVENT,
            "recordKind": null,
            "recordId": null,
            "data": { "email": "ada@example.com", "hook": { "workflowId": EXAMPLE_ID, "triggerId": "hook" } },
            "activityId": EXAMPLE_ID,
            "occurredAt": "2026-11-06T09:00:00.000Z",
        })],
        handler: handler(hook_enrol),
        ..Tool::default()
    });
    let approve_tool = workflow_tool(Tool {
        name: STEP_APPROVAL_TOOL,
        title: "Ask a person before a workflow step's action",
        description: "Asks a person to approve what a step of a workflow an agent published is about to do: a request to an outside address under the Send limit, or deletes past its Grant's limit. Only the workflow calls it, from the step; it changes nothing itself.",
        input: z::object([("enrollmentId", id()), ("stepId", key()), ("kind", z::enumeration(&["send-outside-limit", "bulk-delete"])), ("reason", z::string().min(1).max(500))]),
        output: z::object([("approved", z::boolean())]),
        tables: vec!["workflow_enrollments"],
        action_class: ActionClass::Irreversible,
        principals: vec![PrincipalKind::Workflow],
        permission: Permission { module: MODULE, action: RoleAction::View },
        copy: CopyRule::not_applicable(NOT_COPIED),
        examples: vec![json!({ "enrollmentId": EXAMPLE_ID, "stepId": "s1", "kind": "send-outside-limit", "reason": "A webhook request to https://example.com/lead." })],
        handler: handler(approve),
        ..Tool::default()
    });
    let test_step_tool = workflow_tool(Tool {
        name: TEST_STEP_TOOL,
        title: "Run a step of a workflow test",
        description: "Runs one step of a workflow test on its Record as a run runs it, as the person testing: for real, or dry. Only workflows.test.start and workflows.test.step call it.",
        calls: Some(Calls::Any),
        nested_in: Some(vec!["workflows.test.start", "workflows.test.step"]),
        input: z::object([
            ("workflowId", id()),
            ("stepId", key()),
            ("recordId", id().nullable()),
            ("testId", id()),
            ("revision", z::number().int()),
            ("version", z::number().int().nullable()),
            ("dry", z::boolean()),
            ("log", z::array(log_entry_schema())),
        ]),
        output: test_step_result().extend([("next", key().nullable()), ("waiting", z::boolean()), ("visitorData", z::boolean()), ("trimTo", z::number().int().nullable())]),
        tables: vec!["workflow_enrollments", "workflow_drip_batches"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        copy: CopyRule::not_applicable(NOT_COPIED),
        examples: vec![json!({ "workflowId": EXAMPLE_ID, "stepId": "s1", "recordId": EXAMPLE_ID, "testId": EXAMPLE_ID, "revision": 1, "version": null, "dry": true, "log": [] })],
        handler: handler(test_step),
        ..Tool::default()
    });
    vec![fire_tool, run_tool, copy_contact_tool, hook_tool, approve_tool, test_step_tool]
}
