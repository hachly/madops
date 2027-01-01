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
use madops_base::record::{Place, place_currency};
use madops_base::record::access::{owners_and_admins, user_in_sub_account, user_sees_record, workflow_sees};
use madops_base::record::fields::{LoadFields, load_fields};
use madops_base::record::fitting::{Fitting, call_fitting, log_arrival};
use madops_base::record::filter::{FilterEnvOptions, QueryOptions, Reader, Sort, filter_env, query_records};
use madops_base::record::hooks::can_see;
use madops_base::record::kinds::{kind_spec, record_names};
use madops_base::record::merge::{MergeSpot, empty_merge_fields_words, fields_said_empty, went_without_words, without_item};
use madops_base::record::merge_fields::{INSTANT, MergeLookup, MergeWords, contact_merge_value, contact_phone_field, custom_value_field, custom_values_for, merge_text, owner_part};
use madops_base::record::references::hidden_calendars_in;
use madops_base::record::state::{find_records, take_records, trashed_among};
use madops_base::record::util::{EXAMPLE_ID, derived_id, place_of as tenant_place};
use madops_base::record::visitor_fields::{visitor_fields_of, visitor_merge_field};
use madops_base::seams::code_runtime::{AskPerson, FetchRequest, Reach, reach_out};
use madops_base::seams::engine::{
    DEFAULT_SEND_TIMEOUT_MS, DispatchStateKind, EventAt, HOOK_EVENT, HOOK_TOOL, LISTENER_EVENT, RECORDS_CHANGED, STEP_CONTROL, ScheduledEventInput, SendStepNote, WORKFLOW_CONTACT_COPY, dispatch_state,
    hold_enrollments, move_enrollments, note_send_step, schedule_event, step_control, trigger_listeners,
};
use madops_base::seams::code_runtime::SEND_LIMIT_CHECK;
use madops_base::tenant::{INTERNAL_AGENTS, Principal, PrincipalKind, is_internal_agent};
use madops_base::tool::{ActionClass, Calls, CopyRule, CostEstimate, Permission, RoleAction, SensitiveKind, Spends, Tool, ToolScope, UndoRule, handler};
use madops_base::shared::html_text::email_text;
use madops_base::shared::person_name::split_name;
use madops_base::z::{self, js_trim, number_string};
use serde_json::{Map, Value, json};
use sha2::Sha256;

use crate::agent_tool::{ANSWER, PARTLY, ROUNDS, rounds_did};
use crate::approvals::{ApprovalRow, own_subject};
use crate::catalogue::{FactSight, NAME_READS, SAID, SENDING_KINDS, TRIGGER_BY_KIND, fact_path_of, in_money, money_facts, named_record, named_thing, reaches_contact, tools_of_step};
use crate::code::{CodeOptions, CodeStepError, run_code_step};
use crate::contracts::recorded_contracts;
use crate::definition::{TEMPLATE_FIELDS, conditions, merge_fields, met_path, own_fields, reaches, render, render_deep, render_fields, render_html, step_to_say, steps_of, tells_customer, triggers_of, unreadable_code, with_template_fields};
use crate::enrollments::{ABOUT_CONTACT, EnrollmentRow, IN_UNPROVEN_CHAT, WAITED, enrollments_here, log_enrollment, log_entry, merge_fields_hidden_from, step_errors, step_runs_on, take_enrollment, with_sight, without_kept_answer};
use crate::js::{Obj, num_value, text};
use crate::listen::{Cause, Firing, ListenedEvent, PRIVATE_REPLY, about_of, cause_of, chat_behind, firings_of, name_and_fields, options_hold};
use crate::program::{
    HELD, Pinned, PinnedOf, SEND_BRANCH, STEP_APPROVAL_TOOL, STEP_TOOL, check_id, loop_bodies, pays_wallet, sent_id, timer_id, wait_seconds, waits_days, waits_for_send, waits_in_place, window_id,
    windowed_step,
};
use crate::publishing::{EMAIL_TEMPLATE_PIN, enrolled_kind, lacked_right, let_in_once_key, right_words, without_key};
use crate::running::{RecordOf, Skipped, StartInput, about_branch, facts_of, start_enrollment};
use crate::schemas::{NOT_RUN, id, instant, key, log_entry as log_entry_schema, log_outcome, test_step_result};
use crate::sight::{Judge, Need, facts_as_seen, is_withheld, needs_json, needs_of, one_or_many};
use crate::store::{Scope, db_of, invalid, not_found, parse_definition_value, readable, scope_of, version_of, workflow_or_404};
use crate::timed::{Dated, ZONE_READ, once_by_date, options_of, place_zone_of, replan_dates, replan_stale, timed_now, workflow_zone};
use crate::tools::acting::{Done, Refused, WalletRefused, act, act_fitting, ask_person, call_tool_fitting, data_of, filled_call, find_create, find_create_search, joined, looked_up_by, plain, refuse, visitor_keys_written, wallet_wait};
use crate::tools::ai_step::{ai_step, untrusted_of};
use crate::tools::appointments::{EACH_DATE, Look, STANDING, date_changed, done_before, follow_appointments, look, look_back, while_due};
use crate::tools::common::{APP_ACTION_SIGNING, MODULE, catalogue, network, workflow_tool};
use crate::tools::failures::{FAULT, OUTCOME_UNREAD, REFUSED, SETUP, failure_news, live_page, tell_owner};
use crate::tools::inbound::HOOK_RECEIVE;
use crate::tools::plans::{CHAT_MESSAGE, MESSAGE_SKIPS, MOVED_BY_CHATS, NO_CONTACT, ON_SEVERAL, Plan, PlanRow, Planning, SENDING_TOOLS, StepCall, TheirDeal, acts_for_chat, contact_of_run, conversation_of_run, find_tool, input_shown, kept_of, linked_contact, not_acted, not_sent_of, one_or_all, opportunity_on, opportunity_started, plan_of, run_contact, started_by_chat, targets_of, wallet_block};
use crate::tools::steps::{
    StepRun, UNPROVEN, Untrusted, Values, approval, channel_window, comment_reply, days_later, drip, fact_holds, formatter, goal, handed_on, if_else, interactive, late_send, loop_, other_workflows, path_of, router, split, wait_for,
    waiting_at, webhook, window_zone,
};
use crate::tools::wake::{ERASED_EVENT, ERASURE_READ, ab_test_goals, cleared, end_closed_runs, end_erased, end_when_asked, go_on_with_its_date, menu_fallback, menu_visit, really_erased, scrub_erased, wake_condition_waits, wake_post_approvals, wake_waiting};
use crate::tools::windows::{SEND_WINDOW_CHECK, calling_hours_wait, in_words, window_shut, window_wait};
use crate::trash::trashed_reason;

type Boxed<'a, T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'a>>;

const NOT_COPIED: &str = "It acts on Enrollments, which are never copied.";

const WEBSITE_EVENT: &str = "sites.tracking.event";
const WEBSITE_EVENT_READ: &str = "sites.tracking.events.get";

const VERIFY_NEEDED: &str = "live-ai-agents.verify.needed";
pub const TEST_STEP_TOOL: &str = "workflows.test.steps.run";

pub const TRIGGER_TRIED: &str = "workflows.trigger.tried";

const WAITS_ON_LIVE: [&str; 3] = ["approval", "drip", "workflow"];

const RUNAWAY_STEPS: usize = 500;

const GRANT_DELETES: i64 = 100;

const READS_RECORD: [&str; 16] = ["notify", "task", "manual-action", "assign", "opportunity", "goal", "wait", "update", "charge", "send", "find-create", "invoice", "if-else", "call", "ai-call", "log-call"];

pub(super) const DECIDES: [&str; 8] = ["loop", "formatter", "if-else", "router", "split", "ab-test", "goto", ANSWER];

const MOST_AT_ONCE: usize = 5_000;

const CHARGE_SETTLE_MS: i64 = 3 * 86_400_000;

const CALL_OUTCOME_MS: i64 = 2 * 3_600_000;

const APP_ACTION_TIMEOUT_MS: u64 = 10_000;
const APP_ACTION_ANSWER_BYTES: usize = 1024 * 1024;

const MESSAGE_READ: &str = "conversations.messages.get";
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
    pub activity_id: Option<String>,
    pub by: Option<Value>,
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
        let sight = Sight { ctx: ctx.clone(), place: place.clone(), read: SightRead::As(listener.seen_as.as_ref().map(|seen| (seen.principal.clone(), seen.tool.clone()))), reader: Mutex::new(None), uses: String::new(), no_link: false };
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
                if let Some(work) = &ctx.tenant.work {
                    data.insert("work".into(), json!(work));
                }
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
    uses: String,
    no_link: bool,
}

pub async fn workflow_sight(ctx: &Ctx, place: &Place, listener: &Listener, definition: &Value) -> Result<Sight, Error> {
    let mut uses = stringify(definition);
    let no_link = !SAID.iter().flat_map(|(_, _, said)| said.iter()).any(|(fact, _)| uses.contains(&format!("trigger.{fact}")));
    let steps: Vec<Value> = steps_of(definition).into_iter().filter(|step| s(step, "emailTemplateId").is_some()).collect();
    if !steps.is_empty() {
        let pins = version_of(db_of(ctx)?, &place.account_id, &listener.id, listener.live_version).await?.map_or(Value::Null, |version| version.pins);
        for step in steps {
            uses.push_str(&stringify(&with_template_fields(ctx, &step, template_version(&pins, &step), None).await?[TEMPLATE_FIELDS]));
        }
    }
    Ok(Sight { ctx: ctx.clone(), place: place.clone(), read: SightRead::Workflow(listener.id.clone()), reader: Mutex::new(None), uses, no_link })
}

const NAMES_MOST: usize = 20;

fn name_in<'a>(data: &'a Value, id: &str) -> Option<&'a str> {
    match data {
        Value::Array(items) => items.iter().find_map(|item| name_in(item, id)),
        Value::Object(item) if s(data, "id") == Some(id) => item.get("name").and_then(Value::as_str).filter(|name| !js_trim(name).is_empty()),
        Value::Object(item) => item.values().find_map(|value| name_in(value, id)),
        _ => None,
    }
}

pub async fn name_of(ctx: &Ctx, read: &str, id: &str) -> Result<Option<String>, Error> {
    let mut input = if read.ends_with(".get") { json!({ "id": id }) } else { json!({}) };
    loop {
        let CallResult::Ok { data, .. } = ctx.tools().call(read, input).await? else { return Ok(None) };
        if let Some(name) = name_in(&data, id) {
            return Ok(Some(name.to_owned()));
        }
        let Some(cursor) = s(&data, "cursor") else { return Ok(None) };
        input = json!({ "cursor": cursor });
    }
}

async fn said_now(ctx: &Ctx, facts: &mut Obj, contact_id: Option<&str>, asked: impl Fn(&str) -> bool) -> Result<(), Error> {
    for (id_fact, read, said) in SAID {
        let Some(id) = facts.get(id_fact).filter(|id| id.is_string() && said.iter().any(|(fact, _)| asked(fact))) else { continue };
        let mut input = json!({ id_fact: id });
        if let Some(start) = facts.get("start").filter(|start| start.is_string()) {
            input["start"] = start.clone();
        }
        if id_fact == "bookingId" {
            facts.shift_remove("manageLink");
            if let Some(contact_id) = contact_id {
                input["contactId"] = json!(contact_id);
            }
        }
        if let CallResult::Ok { data: Value::Object(mut said), .. } = ctx.tools().call(read, input).await? {
            if facts.get("opportunityId").is_some_and(Value::is_string) {
                said.shift_remove("opportunityId");
            }
            facts.extend(said);
        }
    }
    Ok(())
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

    async fn named(&self, firing: &Firing) -> Result<Firing, Error> {
        let mut out = firing.clone();
        for (fact, value) in &firing.facts {
            if let Some((named, FactSight::RecordName { kind_fact, kind, .. })) = named_record(fact).filter(|(named, _)| self.uses.contains(named) && !firing.facts.contains_key(*named)) {
                let kind = firing.facts.get(kind_fact).and_then(Value::as_str).unwrap_or(kind);
                let mut names = Vec::new();
                for id in one_or_many(Some(value)).iter().take(NAMES_MOST) {
                    let Some((name, fields)) = name_and_fields(db_of(&self.ctx)?, id, kind).await? else { continue };
                    names.push(name);
                    out.values.get_or_insert_default().insert(named.to_owned(), fields);
                }
                if !names.is_empty() {
                    out.facts.insert(named.to_owned(), json!(names.join(", ")));
                }
                continue;
            }
            let Some(thing) = named_thing(&firing.kind, fact).filter(|thing| self.uses.contains(thing.fact)) else { continue };
            let mut names = Vec::new();
            for id in one_or_many(Some(value)).iter().take(NAMES_MOST) {
                names.extend(name_of(&self.ctx, thing.read, id).await?);
            }
            out.facts.insert(thing.fact.to_owned(), if names.is_empty() { Value::Null } else { json!(names.join(", ")) });
        }
        let contact_id = firing.record_id.as_deref().filter(|_| firing.record_kind.as_deref() == Some("contact"));
        said_now(&self.ctx, &mut out.facts, contact_id, |fact| self.uses.contains(&format!("trigger.{fact}"))).await?;
        for link in ["manageLink", "payLink"].into_iter().filter(|_| self.no_link) {
            if let Some(link) = out.facts.get_mut(link) {
                *link = Value::Null;
            }
        }
        Ok(out)
    }

    pub async fn seen(&self, firing: &Firing) -> Result<Firing, Error> {
        let firing = &self.named(firing).await?;
        let needs = needs_of(&firing.kind, &firing.facts, firing.values.as_ref());
        if needs.is_empty() {
            return Ok(firing.clone());
        }
        let reader = self.reader().await?;
        let judge = reader.as_ref().map(|r| Judge::new(r, self.place.clone(), BTreeMap::new()));
        let mut shown = facts_as_seen(&firing.facts, &needs, firing.record_kind.as_deref(), judge.as_ref()).await?;
        if let (SightRead::As(_), Some(judge)) = (&self.read, &judge) {
            crate::sight::withhold_answers(&mut shown, &needs, judge).await?;
        }
        let mut out = Firing { facts: shown.facts, needs: Some(needs), ..firing.clone() };
        if !shown.withheld.is_empty() {
            let mut withheld = firing.withheld.clone().unwrap_or_default();
            withheld.extend(shown.withheld);
            out.withheld = Some(withheld);
        }
        Ok(out)
    }
}

pub async fn filter_holds(sight: &Sight, filter: Option<&Value>, firing: &Firing) -> Result<bool, Error> {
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
        let money = money_facts(std::slice::from_ref(&firing.kind));
        let units = in_money(&fact, &money);
        let mut value = Some(Value::Object(firing.facts.clone()));
        for part in units.unwrap_or(&fact).split('.') {
            value = match value {
                Some(Value::Object(map)) => map.get(part).cloned(),
                Some(Value::Array(list)) => own_at(Some(&Value::Array(list)), part),
                _ => None,
            };
        }
        if units.is_some() {
            value = value.as_ref().and_then(micros_of).map(|micros| num_value(micros / 1e6));
        }
        match fact_holds(db_of(&sight.ctx)?, &sight.place, &Value::Null, value.as_ref(), &leaf).await {
            Err(Error::Tool(error)) if error.code == ErrorCode::InvalidInput => Ok(false),
            judged => judged,
        }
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

async fn raise_without(ctx: &Ctx, row: &EnrollmentRow, step: &Value, done: &Done) -> Result<(), Error> {
    let held = done.outcome == "skipped";
    let fields = if held { fields_said_empty(done.reason.as_deref().unwrap_or("")) } else { done.without.clone() };
    if fields.is_empty() || row.test {
        return Ok(());
    }
    let Some((page, at_agency)) = live_page(db_of(ctx)?, row).await? else { return Ok(()) };
    let name = row.workflow_name.clone().unwrap_or_else(|| "A workflow".to_owned());
    let news = if held { failure_news(ctx, row, step, done.reason.as_deref()).await? } else { None };
    for field in fields {
        let mut attention = without_item(&name, &field, held);
        attention["key"] = json!(format!("{}{}{field}", without_key(&row.workflow_id), if held { "held:" } else { "" }));
        attention["kind"] = json!("workflow-message-without");
        attention["about"] = json!({ "kind": "workflow", "id": row.workflow_id });
        attention["fix"] = json!({ "label": "Add a fallback", "tool": null, "input": null, "url": format!("{page}?step={}", encode_uri_component(id_of(step))) });
        attention["right"] = json!({ "module": MODULE, "action": "edit" });
        attention["forAccount"] = json!(at_agency);
        let mut data = Map::new();
        data.insert("workflowId".into(), json!(row.workflow_id));
        data.insert("stepId".into(), json!(id_of(step)));
        data.insert("attention".into(), attention);
        if let Some(news) = &news {
            data.insert("notify".into(), news.clone());
        }
        ctx.activity.event(BusinessEventInput::new("workflows.message.went-without", data));
    }
    Ok(())
}

pub fn record_word(row: &EnrollmentRow) -> &'static str {
    match row.record_kind.as_deref() {
        None | Some("contact") => "Contact",
        Some("company") => "Company",
        Some("opportunity") => "Opportunity",
        Some(_) => "Record",
    }
}

async fn turned_away(ctx: &Ctx, mine: &[EnrollmentRow], event_id: &str) -> Result<(), Error> {
    if mine.iter().any(|e| s(&e.started_by, "eventId") == Some(event_id)) {
        return Ok(());
    }
    let going = mine.iter().find(|e| e.status == "active");
    let Some(row) = going.or_else(|| mine.iter().max_by_key(|e| date_parse(&e.started_at))) else { return Ok(()) };
    let one = record_word(row);
    let reason = if going.is_some() { "Not started again: this run was still going.".to_owned() } else { format!("Not started again: this workflow lets each {one} in once.") };
    let db = db_of(ctx)?;
    let place = [Param::from(&row.account_id), Param::from(&row.workflow_id)];
    let told = going.is_some()
        || !db
            .query(
                "SELECT 1 FROM workflow_enrollments WHERE sub_account_id = tenancy.sub_account_id() AND account_id = $1 AND workflow_id = $2 AND NOT test
                    AND log @> jsonb_build_array(jsonb_build_object('stepId', NULL, 'outcome', 'skipped', 'reason', $3::text)) LIMIT 1",
                &[place[0].clone(), place[1].clone(), Param::from(&reason)],
            )
            .await?
            .is_empty();
    let entry = log_entry(ctx.now(), None, "skipped", Some(&reason), Obj::new());
    db.query(
        "UPDATE workflow_enrollments e
            SET log = CASE WHEN e.log -> -1 ->> 'reason' = $4 THEN e.log - (jsonb_array_length(e.log) - 1) ELSE e.log END || jsonb_build_array($5::jsonb), row_version = row_version + 1
          WHERE e.sub_account_id = $1 AND e.account_id = $2 AND e.id = (
                SELECT id FROM workflow_enrollments WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE SKIP LOCKED)",
        &[Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&row.id), Param::from(&reason), Param::json(&entry)],
    )
    .await?;
    if told {
        return Ok(());
    }
    let name = row.workflow_name.clone().unwrap_or_else(|| "A workflow".to_owned());
    let page = format!("automation/workflows/{}?tab=settings", row.workflow_id);
    let data = json!({
        "workflowId": row.workflow_id,
        "attention": {
            "key": let_in_once_key(&row.workflow_id),
            "kind": "workflow-let-in-once",
            "title": format!("{name}: a {one} came back and was not let in"),
            "detail": format!("It lets each {one} in only once. To let them in each time, turn on \"The same Contact can go through it again\" and publish."),
            "about": { "kind": "workflow", "id": row.workflow_id },
            "fix": { "label": "Open Settings", "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), &page) },
            "right": { "module": MODULE, "action": "edit" },
        },
    });
    ctx.activity.event(BusinessEventInput::new("workflows.let-in-once", data.as_object().cloned().unwrap_or_default()));
    Ok(())
}

pub(super) fn pinned_by(db: &Db) -> PinnedOf {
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
        activity_id: s(input, "activityId").map(str::to_owned),
        by: input.get("data").and_then(|d| d.get("by")).cloned(),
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
    let event = website_event_of(&ctx, listened_event(&input)).await?;
    let db = db_of(&ctx)?.clone();
    let firings = match &event {
        None => Vec::new(),
        Some(event) => firings_of(&db, event).await?,
    };
    replan_timed(&ctx, &fired, &firings).await?;
    let timely: &[Firing] = if event.as_ref().is_some_and(|event| event.data.get("late") == Some(&json!(true))) { &[] } else { &firings };
    let enrolled = if fired.type_ == PRIVATE_REPLY { Vec::new() } else { enrol_firings(&ctx, &fired, timely).await? };
    hand_to_listeners(&ctx, &fired.event_id, &fired.type_, timely).await?;
    let pinned = pinned_by(&db);
    let mut moved = follow_appointments(&ctx, &firings, &pinned).await?;
    moved.extend(wake_waiting(&ctx, &firings, &pinned).await?);
    moved.extend(go_on_with_its_date(&ctx, &firings, &pinned).await?);
    wake_post_approvals(&ctx, &firings, &pinned).await?;
    if fired.type_ == RECORDS_CHANGED
        && let Some(record_id) = &fired.record_id
    {
        moved.extend(wake_condition_waits(&ctx, record_id, fired.record_kind.as_deref(), &pinned).await?);
    }
    keep_chat(&ctx, &fired, &firings, &moved).await?;
    let ended_tests = ab_test_goals(&ctx, &firings, &pinned).await?;
    let ended_runs = end_closed_runs(&ctx, &firings, &pinned).await? + end_when_asked(&ctx, &fired, timely, &pinned).await?;
    Ok(if enrolled.is_empty() && ended_tests == 0 && ended_runs == 0 && !ctx.activity.recorded() { kept(&ctx, json!({ "enrolled": [] })) } else { enrolled_out(&enrolled) })
}

async fn keep_chat(ctx: &Ctx, fired: &FiredEvent, firings: &[Firing], moved: &[String]) -> Result<(), Error> {
    if moved.is_empty() {
        return Ok(());
    }
    let db = db_of(ctx)?;
    let own = firings.iter().find_map(|f| acts_for_chat(&f.facts)).map(str::to_owned);
    let chat = if own.is_some() { own } else { chat_behind(db, fired.activity_id.as_deref()).await? };
    let Some(chat) = chat else { return Ok(()) };
    db.query(
        "UPDATE workflow_enrollments SET row_version = row_version + 1,
            log = jsonb_set(log, '{0,input}', coalesce(nullif(log #> '{0,input}', 'null'), '{}') || jsonb_build_object($3::text, coalesce(log #> ARRAY['0', 'input', $3::text], '[]') || to_jsonb($4::text)))
      WHERE account_id = $1 AND id = ANY ($2::uuid[]) AND NOT coalesce(log #> ARRAY['0', 'input', $3::text], '[]') ? $4::text",
        &[Param::from(&ctx.tenant.account_id), Param::array(moved), Param::from(MOVED_BY_CHATS), Param::from(&chat)],
    )
    .await?;
    Ok(())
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
        log.push(log_entry(ctx.now(), Some(id_of(&step)), "stopped", Some(&reason), Obj::new()));
        let out = object(vec![("enrollmentId", json!(row.id)), ("stepId", json!(id_of(&step))), ("outcome", json!("stopped")), ("output", Value::Null), (STEP_CONTROL, json!({ "end": true }))]);
        return save(&ctx, &row, log, None, Value::Null, out, Some(&reason)).await;
    }
    let mut reason: Option<String> = None;
    let mut extra = Obj::new();
    let mut output = Value::Null;
    let contact_id = run_contact(&ctx, &PlanRow::of(&row), &facts_of(&row.log)).await?;
    if ctx.tenant.sub_account_id.is_some() || ctx.tenant.principal.on_behalf_of.as_deref().is_none_or(str::is_empty) {
        extra.insert(FAULT.into(), json!(SETUP));
        reason = Some("The publisher no longer reaches the originating business.".to_owned());
    } else if contact_id.is_none() {
        reason = Some(NO_CONTACT.to_owned());
    } else if Some(row.sub_account_id.as_str()) == s(&step, "toSubAccountId") {
        reason = Some("The Contact is already in the destination business.".to_owned());
    } else {
        let result = ctx
            .tools()
            .call_with(
                "contacts.copy",
                json!({ "id": contact_id, "fromSubAccountId": row.sub_account_id, "toSubAccountId": s(&step, "toSubAccountId") }),
                NestedCallOptions { as_own_action: true, ..NestedCallOptions::default() },
            )
            .await?;
        match &result {
            CallResult::Err(error) if [ErrorCode::Forbidden, ErrorCode::NotFound, ErrorCode::InvalidInput].contains(&error.code) => {
                extra.insert(FAULT.into(), json!(REFUSED));
                reason = Some(error.message.clone());
            }
            _ => output = data_of(result)?,
        }
    }
    let outcome = if reason.as_deref().is_some_and(|r| !r.is_empty()) { "skipped" } else { "done" };
    log.push(log_entry(ctx.now(), Some(id_of(&step)), outcome, reason.as_deref(), extra));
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
    contact: Obj,
    contact_id: Option<String>,
    values: Values,
    custom: Arc<MergeLookup>,
    visitor: Untrusted,
    from_trigger: Untrusted,
    facts: Obj,
    reads: bool,
    words: Arc<Option<MergeWords>>,
    money: Vec<&'static str>,
    told: Option<Untrusted>,
}

fn quick(step: &Value, reads: &Reads) -> bool {
    let named = merge_fields(step);
    DECIDES.contains(&kind_of(step))
        && !is_disabled(step)
        && !(kind_of(step) == "formatter" && step.get("writeTo").is_some())
        && (reads.reads || !reads_record(step))
        && (reads.words.is_some() || !reads_words(&named))
        && !named.iter().any(|name| custom_value_field(name))
}

fn entry_extra(done: &Done, contracts: &Obj, kind: &str, printed: bool) -> Obj {
    let mut extra = Obj::new();
    extra.insert("branch".into(), opt(&done.branch));
    extra.insert("input".into(), done.input.clone());
    extra.insert("output".into(), done.output.clone());
    extra.insert("messageId".into(), opt(&done.message_id));
    extra.insert("contract".into(), contracts.get(kind).filter(|c| !c.is_null()).cloned().unwrap_or(json!(1)));
    if !done.without.is_empty() {
        extra.insert("without".into(), json!(done.without));
    }
    if done.setup || done.refused {
        extra.insert(FAULT.into(), json!(if done.setup { SETUP } else { REFUSED }));
    }
    if done.partly {
        extra.insert(PARTLY.into(), json!(true));
    }
    if printed && let Some(lines) = &done.printed {
        extra.insert("printed".into(), json!(lines));
    }
    extra
}

fn next_round(row: &EnrollmentRow, definition: &Value, log: &mut Vec<Value>, to: i64, entry: &mut Value) {
    if to >= 0 && (to as usize) < log.len() {
        let before = log.split_off(to as usize);
        if row.about.as_deref().is_some_and(|about| about.starts_with("tool:")) {
            entry[ROUNDS] = rounds_did(definition, &before);
        }
    }
}

async fn run(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?.clone();
    let workflow_id = ctx.tenant.principal.id.split('/').next().unwrap_or("").to_owned();
    let enrollment_id = s(&input, "enrollmentId").unwrap_or("").to_owned();
    let step_id: Option<String> = s(&input, "stepId").map(str::to_owned);
    let checking = input.get("check") == Some(&Value::Bool(true));
    let ended = match ctx.services.authorize_as(STEP_TOOL).await {
        Err(Error::Tool(error)) if !ctx.work_went_out() => Some(error.message),
        Err(Error::Tool(_)) | Ok(()) => None,
        Err(error) => return Err(error),
    };
    let row = take_run(&ctx, &db, &enrollment_id, step_id.as_deref().filter(|_| ended.is_none()), &workflow_id).await?;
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
    run_held(&ctx, &db, &mut row, step_id.as_deref(), checking, ended).await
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

pub(super) async fn finish(ctx: &Ctx, row: &mut EnrollmentRow) -> Result<(), Error> {
    let db = db_of(ctx)?.clone();
    run_held(ctx, &db, row, None, false, None).await.map(|_| ())
}

async fn run_held(ctx: &Ctx, db: &Db, row: &mut EnrollmentRow, step_id: Option<&str>, checking: bool, ended: Option<String>) -> Result<Value, Error> {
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
    if let Some(reason) = ended {
        log.push(log_entry(ctx.now(), Some(&step_id), "skipped", Some(&reason), Obj::from_iter([(FAULT.to_owned(), json!(SETUP))])));
        let out = object(vec![("enrollmentId", json!(row.id)), ("stepId", json!(step_id)), ("outcome", json!("skipped")), ("output", Value::Null), (STEP_CONTROL, json!({ "end": true }))]);
        return save(ctx, row, log, None, Value::Null, out, Some(&reason)).await;
    }
    let appointment = match look(ctx, row, &log, &pinned, &step, checking).await? {
        Look::Now(appointment) => appointment,
        Look::Again(log, to) => {
            let at = to.unwrap_or_else(|| step_id.clone());
            let out = object(vec![("enrollmentId", json!(row.id)), ("stepId", json!(step_id)), ("outcome", json!("done")), ("output", Value::Null), (STEP_CONTROL, json!({ "goto": at }))]);
            return save(ctx, row, log, Some(at), Value::Null, out, None).await;
        }
        Look::Over(log, reason) => {
            let out = object(vec![("enrollmentId", json!(row.id)), ("stepId", json!(step_id)), ("outcome", json!("done")), ("output", Value::Null), (STEP_CONTROL, json!({ "end": true }))]);
            return save(ctx, row, log, None, Value::Null, out, Some(reason)).await;
        }
    };
    let step = with_template_fields(ctx, &step, template_version(&pinned.pins, &step), row.record_kind.as_deref()).await?;
    let reads = step_reads(ctx, row, &definition, &step).await?;
    let row_kind = row.record_kind.clone();
    let check = checking && waits_in_place(&step);
    let run_of = |row: &EnrollmentRow, log: &[Value], check: bool, held| {
        let log = Arc::<[Value]>::from(log);
        let (values, untrusted) = with_log(&reads, log.clone());
        StepRun {
            ctx: ctx.clone(),
            row: row.clone(),
            pinned: pinned.clone(),
            record: reads.record.clone(),
            contact: reads.contact.clone(),
            contact_id: reads.contact_id.clone(),
            values,
            untrusted,
            facts: reads.facts.clone(),
            unproven: reads.told.is_some(),
            log,
            check,
            test: false,
            held,
            appointment: appointment.clone(),
        }
    };
    let mut run = run_of(row, &log, check, Some(held));
    let again = done_before(&run, &step);
    let done = match again {
        Some(done) => done,
        None => run_step(&mut run, &step).await?,
    };
    run.retake(&step_id).await?;
    row.record_id = run.row.record_id;
    if let Some(message_id) = &done.message_id {
        note_send_step(db_of(ctx)?, &SendStepNote { message_id: message_id.clone(), enrollment_id: row.id.clone(), step_id: step_id.clone() }).await?;
    }
    raise_without(ctx, row, &step, &done).await?;
    menu_fallback(ctx, row, &definition, &done.outcome).await?;
    let mut entry = log_entry(ctx.now(), Some(&step_id), &done.outcome, done.reason.as_deref(), entry_extra(&done, &contracts, kind_of(&step), true));
    if done.visitor_data || reads_visitor(&step, &run.untrusted) {
        entry = with_key(entry, "visitorData", Value::Bool(true));
    }
    if done.replaces.is_some() && kind_of(&step) == "wait" {
        entry = with_key(entry, WAITED, Value::Bool(true));
    }
    if run.unproven && kind_of(&step) == "ai" {
        entry = with_key(entry, IN_UNPROVEN_CHAT, Value::Bool(true));
    }
    let about = |step: &Value| row_kind.as_deref() != Some("contact") && merge_fields(step).iter().any(|name| name.starts_with("contact."));
    if let Some(contact_id) = reads.contact_id.as_ref().filter(|_| about(&step)) {
        entry = with_key(entry, ABOUT_CONTACT, json!(contact_id));
    }
    match done.replaces {
        Some(at) if at >= 0 && (at as usize) < log.len() => log[at as usize] = entry,
        Some(at) if at >= 0 => {
            log.resize(at as usize, Value::Null);
            log.push(entry);
        }
        _ => {
            if let Some(to) = done.trim_to {
                next_round(row, &definition, &mut log, to, &mut entry);
            }
            log.push(entry);
        }
    }
    let held = waits_in_place(&step) || (kind_of(&step) == "loop" && !is_disabled(&step)) || windowed_step(&step);
    let stops = done.stops == Some(true);
    let branch: Option<String> = done.engine_branch.clone().or_else(|| {
        if waits_for_send(&step) {
            Some(SEND_BRANCH.on.to_owned())
        } else if held && !stops {
            Some(HELD.on.to_owned())
        } else {
            None
        }
    });
    let skip_reason = if done.outcome == "skipped" { done.reason.clone().filter(|r| !r.is_empty()) } else { None };
    let next = if stops || done.ended.is_some() { None } else { after(done.next.clone(), &step_id) };
    let onward = |at: &Option<String>| at.as_ref().map_or(json!({ "end": true }), |at| json!({ "goto": at }));
    let mut control: Option<Value> = if done.branch.is_some() || (done.ended.is_some() && done.engine_branch.is_none()) {
        Some(onward(&next))
    } else {
        branch.map(|branch| json!({ "branch": branch }))
    };
    if let Some(reason) = &skip_reason {
        control = Some(with_key(control.unwrap_or(json!({})), "skipped", json!({ "reason": units(reason, 500) })));
    }
    if DECIDES.contains(&kind_of(&step)) && !check && done.waiting.is_null() && !stops && done.ended.is_none() && next.is_some() {
        let mut at: Option<String> = next.clone();
        let mut ran = 0usize;
        let budget = MOST_AT_ONCE.min((RUNAWAY_STEPS - 1).saturating_sub(steps_since_wait(&log)));
        loop {
            let on = at.as_deref().and_then(|a| step_of(&definition, a)).cloned();
            let Some(on) = on.filter(|on| quick(on, &reads)) else { break };
            if ran >= budget {
                break;
            }
            let mut run = run_of(row, &log, false, None);
            let did = run_step(&mut run, &on).await?;
            let mut logged = log_entry(ctx.now(), Some(id_of(&on)), &did.outcome, did.reason.as_deref(), entry_extra(&did, &contracts, kind_of(&on), false));
            if did.visitor_data || reads_visitor(&on, &run.untrusted) {
                logged = with_key(logged, "visitorData", Value::Bool(true));
            }
            if let Some(contact_id) = reads.contact_id.as_ref().filter(|_| about(&on)) {
                logged = with_key(logged, ABOUT_CONTACT, json!(contact_id));
            }
            if let Some(to) = did.trim_to {
                next_round(row, &definition, &mut log, to, &mut logged);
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
            let out = object(vec![("enrollmentId", json!(row.id)), ("stepId", json!(step_id)), ("outcome", json!(done.outcome)), ("output", done.output.clone()), (STEP_CONTROL, onward(&at))]);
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
    let request_id = input.pointer("/data/hook/requestId").and_then(Value::as_str).map(str::to_owned);
    let out = enrol_from_hook(input, ctx.clone()).await?;
    if let Some(request_id) = request_id
        && out.get("enrolled").and_then(Value::as_array).is_some_and(Vec::is_empty)
    {
        db_of(&ctx)?
            .execute(
                "UPDATE workflow_inbound_requests SET once_key = NULL WHERE account_id = tenancy.account_id() AND sub_account_id = tenancy.sub_account_id() AND id = $1",
                &[Param::from(&request_id)],
            )
            .await?;
    }
    Ok(out)
}

async fn enrol_from_hook(input: Value, ctx: Ctx) -> Result<Value, Error> {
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
        let named = split_name(&text_of("name").unwrap_or_default());
        for (field, name) in [("firstName", named.first_name), ("lastName", named.last_name)] {
            if let Some(name) = name {
                asked.insert(field.into(), json!(name));
            }
        }
        asked.insert("source".into(), json!("Inbound webhook"));
        asked.insert("attribution".into(), json!({ "via": "api" }));
        let options = NestedCallOptions { key: Some("contact".to_owned()), as_own_action: true, ..NestedCallOptions::default() };
        let Fitting { result, left_out } = call_fitting(&ctx.tools(), "contacts.upsert", asked, None, options).await?;
        let made = data_of(result)?;
        let made_id = made.get("contact").and_then(|c| c.get("id")).and_then(Value::as_str).ok_or_else(|| Error::other("Cannot read properties of undefined (reading 'id')"))?;
        log_arrival(&ctx, made_id, None, &left_out);
        contact_id = Some(made_id.to_owned());
    }
    let Some(contact_id) = contact_id else {
        tell_tried(&ctx, &workflow_id, &Told { trigger, matched: false, reason: Some("no-contact".to_owned()) }, s(&input, "occurredAt"));
        return Ok(json!({ "enrolled": [] }));
    };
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
    let Some(sub_account_id) = scope.sub_account_id.clone() else { return Err(not_found().into()) };
    let place = Place { sub_account_id: sub_account_id.clone(), account_id: scope.account_id.clone() };
    let found = match s(&input, "recordId") {
        None => None,
        Some(record_id) => find_records(db, &place, &[record_id.to_owned()], false).await?.get(record_id).cloned(),
    };
    let definition = own_fields(parse_definition_value(version.as_ref().map_or(&workflow.draft, |v| &v.definition))?, found.as_ref().map(|f| f.kind.as_str()));
    let Some(step) = step_of(&definition, s(&input, "stepId").unwrap_or("")).cloned() else { return Err(not_found().into()) };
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
        about: None,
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
        limits: None,
        windows: Some(steps.iter().map(|s| window_id(id_of(s))).collect()),
        until_timers: Some(steps.iter().map(|s| timer_id(id_of(s))).collect()),
    });
    let step = with_template_fields(&ctx, &step, template_version(&pinned.pins, &step), row.record_kind.as_deref()).await?;
    let reads = step_reads(&ctx, &row, &definition, &step).await?;
    let log = Arc::<[Value]>::from(log);
    let (values, untrusted) = with_log(&reads, log.clone());
    let branches = branches_of(&step);
    let answer = |done: Done, sends: Vec<Value>| -> Value {
        if !ctx.activity.recorded() && done.waiting.get("kind").and_then(Value::as_str) != Some("problem") {
            ctx.activity.keep();
        }
        let next = if done.stops == Some(true) || done.ended.is_some() { None } else { done.next.clone().or_else(|| loop_bodies(&definition).get(id_of(&step)).cloned()) };
        let changes: Vec<Value> = done.calls.clone().unwrap_or_default().into_iter().map(|(tool, input)| json!({ "tool": tool, "input": input_shown(input, &step) })).collect();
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
            Some(first) if done.next.is_none() => Done { branch: s(first, "id").map(str::to_owned), next: next_of(first).map(str::to_owned), ..done },
            _ => done,
        }
    };
    let dry = input.get("dry") == Some(&Value::Bool(true));
    let only_shown = !dry && is_internal_agent(ctx.tenant.principal.kind) && reaches_others(&step);
    let dry = dry || only_shown;
    let plain_here = |outcome: &str, reason: Option<&str>| plain(next_of(&step), outcome, reason.map(str::to_owned));
    if dry && !DECIDES.contains(&kind_of(&step)) {
        if is_disabled(&step) {
            return Ok(answer(plain_here("switched-off", Some("The step is switched off.")), Vec::new()));
        }
        if kind_of(&step) == "wait" {
            return Ok(answer(plain_here("waiting", Some("The test waits here. Run it again with Skip waits on to pass waits at once.")), Vec::new()));
        }
        let step = match step_to_say(&step, &*values) {
            Ok(said) => said.step,
            Err(empty) => return Ok(answer(plain_here("skipped", Some(&empty_merge_fields_words(&empty))), Vec::new())),
        };
        let planning = Planning { ctx: ctx.clone(), record: reads.record.clone(), contact: reads.contact.clone(), contact_id: reads.contact_id.clone(), values: values.clone(), untrusted: untrusted.clone(), facts: reads.facts.clone(), row: PlanRow::of(&row), run: row.clone(), pinned: pinned.clone() };
        let refused_here = |error: Error| match Refused::of(&error) {
            Some(refused) => Ok(answer(plain_here("skipped", Some(&refused.message)), Vec::new())),
            None => Err(error),
        };
        let plan = match plan_of(&planning, &step).await {
            Ok(plan) => plan,
            Err(error) => return refused_here(error),
        };
        if let Some(why) = unreadable_code(&step) {
            return Ok(answer(plain_here("failed", Some(&why)), Vec::new()));
        }
        let not_done = if only_shown {
            Some("Shown, not done: it could reach someone other than the User who tests.")
        } else {
            ["code", "webhook", "ai"].contains(&kind_of(&step)).then_some("Not run here, so what later steps read from it is blank. Test this step alone to run it.")
        };
        let mut unsaved: Vec<String> = Vec::new();
        let mut calls = match plan {
            None => {
                if let Some(create) = step.get("create").filter(|_| kind_of(&step) == "find-create") {
                    let (by, search) = find_create_search(&ctx, &step, &*values).await?;
                    let found = if by.is_empty() { Ok(Value::Null) } else { data_of(ctx.tools().call("records.search", search).await?) };
                    let made = json!({ "kind": step["recordKind"], "fields": render_fields(create, &*values) });
                    let fits = match found {
                        Ok(found) if found["count"].as_f64() == Some(0.0) => filled_call(&ctx, "records.create", made, Some(looked_up_by(&step))).await.map(|filled| filled.unsaved),
                        found => found.map(|_| Vec::new()),
                    };
                    match fits {
                        Ok(left_out) => unsaved.extend(left_out),
                        Err(error) => {
                            let Some(refused) = Refused::of(&error) else { return Err(error) };
                            return Ok(answer(onward(plain_here("skipped", Some(&refused.message))), Vec::new()));
                        }
                    }
                }
                let (calls, sends) = unplanned(&step, charge_amount(&ctx, &step).await?, &reads.contact, &values);
                return Ok(answer(onward(Done { calls: Some(calls), ..plain_here(NOT_RUN, not_done.or(joined(&unsaved).as_deref())) }), sends));
            }
            Some(Plan::Skip(skip)) => return Ok(answer(plain_here("skipped", Some(&skip)), Vec::new())),
            Some(Plan::Calls { calls, .. }) => calls,
        };
        for call in &mut calls {
            match filled_call(&ctx, &call.tool, call.input.clone(), None).await {
                Ok(filled) => {
                    call.input = filled.input;
                    unsaved.extend(filled.unsaved);
                }
                Err(error) => return refused_here(error),
            }
        }
        let listed = Done { calls: Some(calls.iter().map(|c| (c.tool.clone(), c.input.clone())).collect()), ..plain_here(NOT_RUN, not_done.or(joined(&unsaved).as_deref())) };
        if kind_of(&step) != "send" {
            return Ok(answer(onward(listed), Vec::new()));
        }
        return Ok(answer(listed, vec![message_shown(&ctx, &row, &step, &reads, &values).await?]));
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
    let Look::Now(appointment) = look(&ctx, &row, &log, &pinned, &step, false).await? else { return Err(Error::other("a test run follows no appointment")) };
    let mut run = StepRun {
        ctx: ctx.clone(),
        row: row.clone(),
        pinned: pinned.clone(),
        record: reads.record.clone(),
        contact: reads.contact.clone(),
        contact_id: reads.contact_id.clone(),
        values: values.clone(),
        untrusted: untrusted.clone(),
        facts: reads.facts.clone(),
        unproven: reads.told.is_some(),
        log,
        check: false,
        test: true,
        held: None,
        appointment,
    };
    let done = run_step(&mut run, &ran).await?;
    let done = if done.engine_branch.as_deref() == Some(SEND_BRANCH.sending) { Done { outcome: "done".to_owned(), next: next_of(&step).map(str::to_owned), ..done } } else { done };
    let done = match s(&step, "writeTo") {
        Some(field) if dry && done.outcome == "done" => Done { reason: Some(format!("Worked out, but not written to {field}: this test writes nothing.")), ..done },
        _ => done,
    };
    let sends = if kind_of(&step) == "send" && done.outcome == "done" { vec![message_shown(&ctx, &row, &step, &reads, &values).await?] } else { Vec::new() };
    Ok(answer(done, sends))
}

async fn message_shown(ctx: &Ctx, row: &EnrollmentRow, step: &Value, reads: &Reads, values: &Values) -> Result<Value, Error> {
    let to = match s(step, "address") {
        Some(address) => render(address, &**values, true),
        None => {
            let own = reads.contact_id.as_deref();
            let linked = linked_contact(ctx, &PlanRow::of(row), own, step).await?.ok().flatten().filter(|id| own != Some(id));
            let theirs = match linked {
                Some(id) => data_of(ctx.tools().call("contacts.get", json!({ "id": id })).await?)?,
                None => Value::Object(reads.contact.clone()),
            };
            text(theirs.get(if s(step, "channel") == Some("email") { "email" } else { "phone" }))
        }
    };
    let body = match s(step, "html") {
        Some(html) => email_text(&render_html(html, &**values)).unwrap_or_default(),
        None => render(s(step, "body").or(s(step, "subject")).unwrap_or(""), &**values, false),
    };
    Ok(json!({ "channel": step.get("channel"), "to": to, "body": body }))
}

fn unplanned(step: &Value, amount: Value, contact: &Obj, values: &Values) -> (Vec<(String, Value)>, Vec<Value>) {
    let who = json!({ "contactId": contact.get("id"), "to": contact.get("phone") });
    let with = |key: &str, value: Value| with_key(who.clone(), key, value);
    let call = match kind_of(step) {
        "interactive" => {
            let body = render(s(step, "body").unwrap_or(""), &**values, false);
            return (Vec::new(), vec![json!({ "channel": step["channel"], "to": text(contact.get("phone")), "body": body })]);
        }
        "call" => ("calls.start", who),
        "ai-call" => ("live-ai-agents.outbound.start", with("id", step["agentId"].clone())),
        "charge" => ("payments.cards.charge", with("amount", amount)),
        "workflow" if s(step, "action") == Some("add") => ("workflows.enrol", with("workflowIds", step["workflowIds"].clone())),
        _ => return Default::default(),
    };
    (vec![(call.0.to_owned(), call.1)], Vec::new())
}

pub fn reaches_others(step: &Value) -> bool {
    let changes = |name: &str| find_tool(name).is_none_or(|tool| tool.action_class != ActionClass::Read);
    if step["target"].is_object() {
        return true;
    }
    match kind_of(step) {
        "send" => step.pointer("/to/linked").is_some() || ["address", "cc", "bcc"].iter().any(|key| step.get(*key).is_some_and(truthy)),
        "tool" => s(step, "tool").is_none_or(changes),
        "ai" => {
            let agent = &step["agent"];
            ["liveAgentId", "mcpServerIds"].iter().any(|key| agent[*key].is_string() || agent[*key].as_array().is_some_and(|ids| !ids.is_empty()))
                || agent["tools"].as_array().is_some_and(|tools| tools.iter().any(|name| name.as_str().is_none_or(changes)))
        }
        "find-create" => true,
        _ => false,
    }
}

fn steps_since_wait(log: &[Value]) -> usize {
    let mut n = 0;
    for entry in log.iter().rev() {
        if entry.is_null() || entry.get("stepId").is_none_or(Value::is_null) || entry.get("outcome").and_then(Value::as_str) == Some("waiting") || entry.get(WAITED).is_some() {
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
    let cause = if rows.is_empty() { None } else { cause_of(db, input.activity_id.as_deref(), input.by.as_ref()).await? };
    let chat = if rows.is_empty() { None } else { chat_behind(db, input.activity_id.as_deref()).await? };
    for row in &rows {
        let Some(definition) = readable(parse_definition_value(&row.definition))? else { continue };
        let triggers = triggers_of(&definition);
        let mut started: HashSet<String> = HashSet::new();
        let mut sees: Option<madops_base::record::access::SeesRecord> = None;
        let sight = workflow_sight(ctx, &place, row, &definition).await?;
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
            let on = firing.facts.get("calendarId").and_then(Value::as_str).unwrap_or("");
            let unseen = match sight.reader().await? {
                Some(reader) if !on.is_empty() => !hidden_calendars_in(&reader, &place, on).await?.is_empty(),
                _ => false,
            };
            let hook = firing.facts.get("hook").filter(|h| h.is_object() || h.is_array());
            for t in &triggers {
                if s(t, "kind") != Some(firing.kind.as_str()) || s(t, "start").is_none() {
                    continue;
                }
                if let Some(hook) = hook
                    && (hook.get("workflowId") != Some(&json!(row.id)) || hook.get("triggerId") != t.get("id"))
                {
                    continue;
                }
                if unseen {
                    missed(t, "not-visible");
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
            if cause.as_ref().is_some_and(|c| c.workflow_id() == row.id) {
                missed(&trigger, "own-change");
                continue;
            }
            let taken = trigger.clone();
            let why_missed = missed.clone();
            let why: Skipped = Arc::new(move |reason: &str| why_missed(&taken, reason));
            let mut facts = firing.facts.clone();
            facts.extend(chat.as_ref().map(|id| (CHAT_MESSAGE.to_owned(), json!(id))));
            let made = enrol_one(
                ctx,
                row,
                &definition,
                &trigger,
                record.as_ref().map(|r| RecordOf { id: r.id.clone(), kind: r.kind.clone() }),
                facts,
                &input.event_id,
                firing.needs.as_deref(),
                cause.as_ref(),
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
            tell_tried(ctx, &row.id, &told, input.occurred_at.as_deref());
        }
    }
    Ok(enrolled)
}

fn tell_tried(ctx: &Ctx, workflow_id: &str, told: &Told, at: Option<&str>) {
    let data = json!({
        "tryId": new_id(),
        "workflowId": workflow_id,
        "triggerId": told.trigger.get("id").cloned().unwrap_or(Value::Null),
        "triggerKind": told.trigger.get("kind").cloned().unwrap_or(Value::Null),
        "matched": told.matched,
        "reason": told.reason,
        "at": at.map_or_else(|| iso_ms(ctx.now()), str::to_owned),
    });
    ctx.activity.event(BusinessEventInput::new(TRIGGER_TRIED, data.as_object().cloned().unwrap_or_default()));
}

fn replanned(kind: &str, event: &str) -> Vec<&'static str> {
    match (kind, event) {
        ("task", RECORDS_CHANGED | "tasks.created") => vec!["task.due"],
        ("opportunity", RECORDS_CHANGED | "opportunities.created") => vec!["record.date", "opportunity.stale"],
        ("opportunity", "opportunities.stage-changed" | "opportunities.status-changed") => vec!["opportunity.stale"],
        (_, RECORDS_CHANGED | "contacts.created" | "companies.created" | "custom-objects.records.created") => vec!["record.date"],
        _ => Vec::new(),
    }
}

async fn replan_timed(ctx: &Ctx, input: &FiredEvent, firings: &[Firing]) -> Result<(), Error> {
    let (Some(record_kind), Some(record_id), Some(sub)) = (&input.record_kind, &input.record_id, &ctx.tenant.sub_account_id) else { return Ok(()) };
    let kinds: Vec<String> = replanned(record_kind, &input.type_).into_iter().map(str::to_owned).collect();
    if kinds.is_empty() {
        return Ok(());
    }
    let db = db_of(ctx)?;
    let rows = db
        .query(
            "SELECT w.id, w.live_version, v.definition FROM workflows w
       JOIN workflow_versions v ON v.account_id = w.account_id AND v.workflow_id = w.id AND v.number = w.live_version
      WHERE w.account_id = $1 AND w.sub_account_id = $2 AND w.status IN ('published', 'paused') AND w.deleted_at IS NULL
        AND EXISTS (SELECT 1 FROM jsonb_array_elements(coalesce(v.definition -> 'triggers', '[]')) t WHERE t ->> 'kind' = ANY ($3::text[]))",
            &[Param::from(&ctx.tenant.account_id), Param::from(sub), Param::array(&kinds)],
        )
        .await?;
    let mut place_zone: Option<Option<String>> = None;
    for row in rows.iter().map(Listener::from_row) {
        let Some(definition) = readable(parse_definition_value(&row.definition))? else { continue };
        for trigger in triggers_of(&definition) {
            let kind = kind_of(&trigger);
            if !kinds.iter().any(|k| k == kind) || (kind == "record.date" && enrolled_kind(&trigger) != *record_kind) {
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
                let mut dates = replan_dates(db, &place, &row.id, &definition, &trigger, std::slice::from_ref(record_id), zone.as_deref()).await?;
                if dates.is_empty() && options_of(&trigger).get("field").and_then(Value::as_str).is_some_and(|field| cleared(firings, field)) {
                    dates.push((Dated { id: record_id.clone(), value: String::new(), zone: workflow_zone(&definition, zone.as_deref()) }, true));
                }
                for (dated, comes_again) in dates.iter().filter(|_| once_by_date(&trigger)) {
                    date_changed(ctx, &row.id, &trigger, dated, *comes_again).await?;
                }
            }
        }
    }
    Ok(())
}

fn been_there(run: &EnrollmentRow, trigger: &Value, start: &str, triggers: &[Value]) -> bool {
    let by = s(&run.started_by, "triggerId");
    run.log.is_empty()
        || run.current_step_id.as_deref() == Some(start)
        || run.log.iter().any(|line| s(line, "stepId") == Some(start))
        || by.is_some_and(|by| s(trigger, "id") == Some(by) || triggers.iter().any(|t| s(t, "id") == Some(by) && s(t, "start") == Some(start)))
}

async fn still_ahead(db: &Db, run: &EnrollmentRow, start: &str) -> Result<bool, Error> {
    let Some(at) = run.current_step_id.as_deref() else { return Ok(false) };
    Ok(reaches(&pinned_of(db, run).await?.definition, at, &|step| id_of(step) == start, None, None))
}

async fn go_on_from(ctx: &Ctx, run: &EnrollmentRow, start: &str, came: Value) -> Result<Option<EnrollmentRow>, Error> {
    let db = db_of(ctx)?;
    let me = [Param::from(&run.sub_account_id), Param::from(&run.account_id), Param::from(&run.id)];
    let found = enrollments_here(db, "e.sub_account_id = $1 AND e.account_id = $2 AND e.id = $3 AND e.status = 'active' FOR UPDATE OF e", &me, false, None).await?;
    let Some(row) = found.into_iter().next() else { return Ok(None) };
    let pinned = pinned_of(db, &row).await?;
    let Some(at) = row.current_step_id.as_deref().filter(|at| step_of(&pinned.definition, at).is_some_and(|step| STANDING.contains(&kind_of(step)))) else { return Ok(None) };
    if move_enrollments(db, std::slice::from_ref(&row.id), start, ctx.tenant.caused_at.as_deref()).await?.is_empty() {
        return Ok(None);
    }
    let mut log = row.log.clone();
    if let Some(waited) = waiting_at(&log, at) {
        let mut left = without_kept_answer(&log[waited]).as_object().cloned().unwrap_or_default();
        left.insert("outcome".into(), json!("skipped"));
        left.insert("reason".into(), json!("Another trigger came, so the Enrollment left this step."));
        log[waited] = Value::Object(left);
    }
    log.push(came);
    let mut values = me.to_vec();
    values.extend([Param::from(start), Param::json(&Value::Array(log))]);
    db.query("UPDATE workflow_enrollments SET current_step_id = $4, waiting_on = NULL, log = $5, row_version = row_version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &values).await?;
    let after = enrollments_here(db, "e.sub_account_id = $1 AND e.account_id = $2 AND e.id = $3", &me, false, None).await?.into_iter().next();
    if let Some(after) = &after {
        log_enrollment(ctx, Some(&row), after);
    }
    Ok(after)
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
    cause: Option<&Cause>,
    why: Option<Skipped>,
) -> Result<Option<EnrollmentRow>, Error> {
    let Some(start) = s(trigger, "start") else { return Ok(None) };
    let db = db_of(ctx)?;
    let (mut about, about_facts) = about_of(kind_of(trigger), &facts).unzip();
    let mut extra = Obj::new();
    extra.insert("input".into(), Value::Object(facts.clone()));
    extra.insert(EACH_DATE.into(), json!(true));
    let started = log_entry(ctx.now(), None, "started", Some(&format!("Started by the trigger {}.", trigger_words(trigger))), extra);
    let sight = needs.map(|n| needs_json(n));
    let started = with_sight(&started, sight.as_ref().and_then(Value::as_object));
    let reentry = definition.get("settings").and_then(|s| s.get("reentry")).is_some_and(truthy);
    if let Some(record) = &record {
        db.query("SELECT pg_advisory_xact_lock(hashtext($1))", &[Param::from(format!("workflows.enrol:{}:{}", row.id, record.id))]).await?;
        let mine = enrollments_here(
            db,
            "e.account_id = $1 AND e.workflow_id = $2 AND e.record_id = $3 AND NOT e.test
              AND (NOT $6::boolean OR coalesce(e.about, '') = $4::text OR starts_with(e.about, $4::text || ':') OR (e.about IS NULL AND e.log -> 0 -> 'input' @> $5::jsonb))",
            &[Param::from(&ctx.tenant.account_id), Param::from(&row.id), Param::from(&record.id), Param::from(about.clone().unwrap_or_default()), Param::json(&about_facts.unwrap_or(Value::Null)), Param::from(reentry)],
            false,
            None,
        )
        .await?;
        let triggers = triggers_of(definition);
        let mut in_the_way = false;
        for run in mine.iter().filter(|e| e.status == "active") {
            if been_there(run, trigger, start, &triggers) {
                in_the_way = true;
                break;
            }
            if still_ahead(db, run, start).await? {
                let (own, its) = (about.as_deref().unwrap_or_default(), run.about.as_deref().unwrap_or_default());
                if !reentry && its != own && !its.starts_with(&format!("{own}:")) {
                    in_the_way = true;
                    break;
                }
                let came = format!("The trigger {} came, so the Enrollment went on from its step.", trigger_words(trigger));
                if let Some(onward) = go_on_from(ctx, run, start, with_key(started.clone(), "reason", json!(came))).await? {
                    return Ok(Some(onward));
                }
                in_the_way = true;
            }
        }
        if in_the_way {
            if let Some(why) = &why {
                why("already-active");
            }
            turned_away(ctx, &mine, event_id).await?;
            return Ok(None);
        }
        if !reentry && mine.iter().any(|run| been_there(run, trigger, start, &triggers)) {
            if let Some(why) = &why {
                why("reentry-off");
            }
            turned_away(ctx, &mine, event_id).await?;
            return Ok(None);
        }
        if triggers.first().and_then(|first| s(first, "start")) != Some(start) || mine.iter().any(|run| run.status == "active" && run.about == about) {
            about = Some(about_branch(about.as_deref(), start));
        }
    }
    let principal = match (cause, facts.get("actor")) {
        (Some(cause), _) => json!({ "kind": cause.kind, "id": cause.id }),
        (None, Some(Value::Object(actor))) if actor.contains_key("kind") && actor.contains_key("id") => {
            json!({ "kind": crate::js::string(actor.get("kind")), "id": crate::js::string(actor.get("id")) })
        }
        _ => Value::Null,
    };
    start_enrollment(
        ctx,
        &StartInput {
            workflow_id: row.id.clone(),
            version: row.live_version,
            record,
            about,
            started_by: json!({ "kind": "trigger", "principal": principal, "triggerId": trigger.get("id").cloned().unwrap_or(Value::Null), "eventId": event_id, "workflowId": null }),
            started,
            event_id: Some(event_id.to_owned()),
            start: start.to_owned(),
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
    let key = format!("{}/{}/{}", row.account_id, row.id, row.version);
    if let Some(hit) = PINNED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).0.get(&key) {
        return Ok(hit.clone());
    }
    let mut pinned = read_pinned(db, row).await?;
    pinned.definition = own_fields(pinned.definition, row.record_kind.as_deref());
    let pinned = Arc::new(pinned);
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
        return Ok(Pinned { definition, contracts, type_, sub_account_id, pins, limits: None, windows: Some(windows), until_timers: Some(until_timers) });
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
    Ok(Pinned { definition, contracts, type_, sub_account_id, pins, limits: None, windows: None, until_timers: None })
}

fn template_version<'a>(pins: &'a Value, step: &Value) -> Option<&'a Value> {
    let id = s(step, "emailTemplateId")?;
    pins.as_array()?.iter().find(|pin| s(pin, "kind") == Some(EMAIL_TEMPLATE_PIN) && s(pin, "id") == Some(id))?.get("version")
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
    let mut record_value = Value::Object(record.clone());
    let words = MergeWords::for_contact(db_of(ctx)?, &place, named, Some(&mut record_value)).await?;
    let visitor_set = if ok { Some(visitor_fields_of(db_of(ctx)?, &place, &record_value).await?) } else { None };
    let trigger_value = Value::Object(trigger);
    let held_record = record_value.clone();
    let values: Values = Arc::new(move |name: &str, spot: Option<&MergeSpot>| -> Option<Value> {
        let record = &held_record;
        let nonnull = |v: Option<Value>| v.filter(|v| !v.is_null());
        if owner_part(name).is_some() {
            return nonnull(contact_merge_value(Some(record), name));
        }
        if custom_value_field(name) {
            return custom(name, spot).map(Value::String);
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
    let read = values;
    let values: Values = Arc::new(move |name: &str, spot: Option<&MergeSpot>| -> Option<Value> {
        let value = read(name, spot)?;
        let typed = name.starts_with("record.") || name.starts_with("contact.") || owner_part(name).is_some();
        match (&words, spot) {
            (Some(words), Some(at)) if typed && (!at.is_raw() || contact_phone_field(name)) => Some(words.contact_text(name, &value, spot).map_or(value, Value::String)),
            _ => Some(value),
        }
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

fn reader_of(kind: &str) -> Option<&'static str> {
    match kind {
        "company" => Some("companies.get"),
        "opportunity" => Some("opportunities.get"),
        "ticket" => Some("tickets.get"),
        "task" => Some("tasks.get"),
        "project" => Some("projects.get"),
        kind if kind.starts_with("custom:") => Some("custom-objects.records.get"),
        _ => None,
    }
}

async fn own_record(ctx: &Ctx, kind: &str, id: &str) -> Result<Obj, Error> {
    let mut out = match reader_of(kind) {
        None => Obj::new(),
        Some(reader) => match ctx.tools().call(reader, json!({ "id": id })).await? {
            CallResult::Ok { data: Value::Object(data), .. } => data,
            _ => Obj::new(),
        },
    };
    if out.get("ownerId").is_none_or(Value::is_null) {
        let doer = out.get("assigneeId").or_else(|| out.get("assigneeIds").and_then(|ids| ids.get(0))).cloned();
        out.insert("ownerId".into(), doer.unwrap_or(Value::Null));
    }
    if out.get("name").is_none_or(Value::is_null)
        && let Some(sub_account_id) = &ctx.tenant.sub_account_id
        && let Some(name) = record_names(db_of(ctx)?, sub_account_id, &[id.to_owned()], None).await?.shift_remove(id)
    {
        out.insert("name".into(), json!(name));
    }
    out.insert("id".into(), json!(id));
    out.insert("kind".into(), json!(kind));
    Ok(out)
}

pub static SUBJECT_READS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    [&NAME_READS[..], &["companies.get", "contacts.get", "custom-objects.records.get", "custom-values.list", "opportunities.get", "phone-numbers.list", "projects.get", "records.links.list", "tasks.get", "tickets.get"]].concat()
});

pub async fn subject_reads(ctx: &Ctx, run: &EnrollmentRow, asked: &ApprovalRow) -> Result<(Values, Option<String>), Error> {
    let version = version_of(db_of(ctx)?, &run.account_id, &run.workflow_id, run.version).await?;
    let definition = version.and_then(|v| parse_definition_value(&v.definition).ok()).unwrap_or_else(|| json!({}));
    let reads = match step_reads(ctx, run, &definition, &json!({ "id": asked.step_id, "kind": "approval", "subject": own_subject(asked, run) })).await {
        Err(Error::Tool(_)) => return Ok((Arc::new(|_, _| None), None)),
        read => read?,
    };
    Ok((with_log(&reads, Arc::<[Value]>::from(run.log.as_slice())).0, reads.contact_id))
}

async fn step_reads(ctx: &Ctx, row: &EnrollmentRow, definition: &Value, step: &Value) -> Result<Reads, Error> {
    let mut facts = facts_of(&row.log);
    let reads = reads_record(step);
    let named = merge_fields(step);
    let mut told = facts.clone();
    let contact_id = row.record_id.as_deref().filter(|_| row.record_kind.as_deref() == Some("contact"));
    said_now(ctx, &mut told, contact_id, |fact| named.iter().any(|name| name.strip_prefix("trigger.") == Some(fact))).await?;
    let own = run_contact(ctx, &PlanRow::of(row), &facts).await?;
    let linked = linked_contact(ctx, &PlanRow::of(row), own.as_deref(), step).await?;
    let of_run = conversation_of_run(row.record_kind.as_deref(), &facts).filter(|_| matches!(linked, Ok(None))).map(str::to_owned);
    let contact_id = match linked {
        Ok(Some(linked)) if row.record_kind.as_deref() != Some("contact") => Some(linked),
        _ => own,
    };
    if let Some(contact_id) = contact_id.as_ref().filter(|_| kind_of(step) == "ai" && s(step, "task") == Some("agent")) {
        let started = row.log.iter().filter(|e| e["stepId"].is_null()).filter_map(|e| acts_for_chat(e["input"].as_object()?));
        let moved = row.log.first().and_then(|e| e["input"][MOVED_BY_CHATS].as_array()).into_iter().flatten().filter_map(Value::as_str);
        for chat in started.chain(moved) {
            if acts_for_chat(&facts) != Some(chat) && !writer_proven(ctx, json!({ "contactId": contact_id, "messageId": chat })).await? {
                facts.insert(CHAT_MESSAGE.to_owned(), json!(chat));
                break;
            }
        }
    }
    let got = match &contact_id {
        Some(contact_id) if reads => Some(record_values(ctx, contact_id, told.clone(), &[], Some(&named)).await?),
        _ => None,
    };
    let (contact, of_contact, visitor) = match got {
        Some(got) => (got.record, Some(got.values), got.visitor),
        None => (Obj::new(), None, Arc::new(|_: &str| false) as Untrusted),
    };
    let (record, values, visitor) = match (row.record_kind.as_deref(), &row.record_id, of_contact) {
        (Some("contact"), Some(_), Some(values)) => (contact.clone(), values, visitor),
        (kind, id, of_contact) => {
            let record = match (kind, id) {
                (Some(kind), Some(id)) if reads => own_record(ctx, kind, id).await?,
                _ => object(vec![("id", opt(id)), ("kind", opt(&row.record_kind))]).as_object().cloned().unwrap_or_default(),
            };
            let values = values_of(ctx, row, &told, &record, contact_id.clone(), of_contact, &named).await?;
            (record, values, Arc::new(move |name: &str| visitor(name) || (name.starts_with("record.") && name != "record.id")) as Untrusted)
        }
    };
    let custom = Arc::new(custom_values_for(ctx, &named).await?);
    let from_trigger = untrusted_of(definition, None);
    let mut words = if reads_words(&named) { Some(MergeWords::load(db_of(ctx)?, &tenant_place(&ctx.tenant)?, &[]).await?) } else { None };
    if let Some(words) = words.as_mut().filter(|_| tells_customer(step)) {
        words.clocks = booking_clocks(ctx, &facts, contact_of_run(&row.record_kind, &row.record_id), &row.log, &named).await?;
    }
    let started = row.started_by.get("triggerId").and_then(Value::as_str);
    let money = money_facts(&triggers_of(definition).iter().filter(|t| started.is_none_or(|id| id_of(t) == id)).map(|t| kind_of(t).to_owned()).collect::<Vec<_>>());
    let mut reads = Reads { record, contact, contact_id, values, custom, visitor, from_trigger, facts, reads, words: Arc::new(words), money, told: None };
    let values = with_log(&reads, Arc::from(row.log.as_slice())).0;
    if let (Some(contact_id), Some(mut ask)) = (&reads.contact_id, chat_told(step, of_run.as_deref(), &reads.facts, &values)) {
        ask["contactId"] = json!(contact_id);
        reads.told = (!writer_proven(ctx, ask).await?).then(|| told_unproven(definition, started_by_chat(&reads.facts).is_some()));
    }
    Ok(reads)
}

async fn writer_proven(ctx: &Ctx, ask: Value) -> Result<bool, Error> {
    Ok(matches!(ctx.tools().call(VERIFY_NEEDED, ask).await?, CallResult::Ok { data, .. } if data["needed"] == false))
}

fn chat_told(step: &Value, of_run: Option<&str>, facts: &Obj, values: &Values) -> Option<Value> {
    let (kind, input) = (kind_of(step), &step["input"]);
    let in_chat = ["send", "interactive"].contains(&kind) && s(step, "channel") == Some("live-chat");
    let (by, id, channel) = if kind == "tool" && s(step, "tool") == Some("conversations.send") {
        let (by, id) = [("conversationId", "conversationId"), ("answers", "messageId")].into_iter().find_map(|(from, by)| Some((by, s(input, from)?)))?;
        (by, render(id, &**values, true), s(input, "channel").or_else(|| s(input, "channelAccountId").map(|_| "live-chat")))
    } else if let Some(id) = of_run.filter(|_| kind == "send" && in_chat) {
        ("conversationId", id.to_owned(), Some("live-chat"))
    } else {
        ("messageId", started_by_chat(facts).filter(|_| kind == "ai" || in_chat)?.to_owned(), None)
    };
    let mut ask = json!({ by: id });
    if let Some(channel) = channel {
        ask["channel"] = json!(channel);
    }
    Some(ask).filter(|_| is_uuid(&id))
}

fn told_unproven(definition: &Value, answers: bool) -> Untrusted {
    let steps = steps_of(definition);
    Arc::new(move |name: &str| {
        let path: Vec<&str> = name.split('.').collect();
        match path.as_slice() {
            ["record" | "contact", "id"] | ["trigger" | "steps", .., "id" | "contactId" | "conversationId"] => true,
            ["trigger", ..] => answers,
            ["steps", id, rest @ ..] => steps.iter().find(|step| id_of(step) == *id).is_some_and(|step| match kind_of(step) {
                "ai" => answers && s(step, "task") != Some("agent"),
                "interactive" => answers && s(step, "channel") == Some("live-chat"),
                "book-appointment" => matches!(rest, ["start" | "end"]),
                "tool" => s(step, "tool") == Some("calendars.bookings.create") && matches!(rest, ["start" | "end"]),
                _ => false,
            }),
            _ => custom_value_field(name) && owner_part(name).is_none(),
        }
    })
}

async fn booking_clocks(ctx: &Ctx, facts: &Obj, contact_id: Option<&str>, log: &[Value], named: &[String]) -> Result<HashMap<i64, (String, Option<String>)>, Error> {
    let mut asked: BTreeMap<(&str, &str), Vec<Value>> = BTreeMap::new();
    let started = ["bookingId", "calendarId"].into_iter().find_map(|of| Some((of, facts.get(of)?.as_str()?)));
    for name in named {
        let path: Vec<&str> = name.split('.').collect();
        let (of, value) = match path.as_slice() {
            ["trigger", fact] => (started, facts.get(*fact).cloned()),
            ["steps", step, rest @ ..] => {
                let Some(output) = given_by(log, step).and_then(|entry| entry.get("output")) else { continue };
                let own = if output.get("calendarId").is_some() { s(output, "id").map(|id| ("bookingId", id)) } else { None };
                (own.or(started), own_path(Some(output), rest))
            }
            _ => continue,
        };
        if let (Some(of), Some(value)) = (of, value.filter(|value| value.as_str().is_some_and(|at| INSTANT.is_match(at)))) {
            asked.entry(of).or_default().push(value);
        }
    }
    let mut clocks = HashMap::new();
    for ((of, id), times) in asked {
        let mut ask = json!({ of: id, "times": times });
        if let Some(contact_id) = contact_id {
            ask["contactId"] = json!(contact_id);
        }
        let CallResult::Ok { data, .. } = ctx.tools().call("calendars.bookings.said", ask).await? else { continue };
        let clock = |clock: &Value| Some((s(clock, "at").and_then(date_parse)?, (s(clock, "zone")?.to_owned(), s(clock, "name").map(str::to_owned))));
        clocks.extend(data["clocks"].as_array().into_iter().flatten().filter_map(clock));
    }
    Ok(clocks)
}

fn reads_words(named: &[String]) -> bool {
    named.iter().any(|n| n.starts_with("trigger.") || n.starts_with("steps."))
}

fn micros_of(value: &Value) -> Option<f64> {
    value.get("amountMicros").unwrap_or(value).as_f64()
}

pub fn amounts_told(values: Values, facts: &Obj, money: Vec<&'static str>, words: Option<&MergeWords>) -> Values {
    let currency = facts.get("currency").and_then(Value::as_str).filter(|c| !c.is_empty()).or_else(|| words.map(MergeWords::currency)).map(str::to_owned);
    Arc::new(move |name: &str, spot: Option<&MergeSpot>| -> Option<Value> {
        let path = name.strip_prefix("trigger.").unwrap_or("");
        let units = in_money(path, &money);
        let Some(fact) = units.or_else(|| money.contains(&path).then_some(path)) else { return values(name, spot) };
        let value = values(&format!("trigger.{fact}"), spot);
        let Some(micros) = value.as_ref().and_then(micros_of) else { return value };
        let own = value.as_ref().and_then(|v| s(v, "currency")).map(str::to_owned).or_else(|| currency.clone());
        match (spot, own) {
            (Some(spot), Some(currency)) if spot.as_money || !spot.is_raw() => {
                let amount = json!({ "amountMicros": num_value(micros), "currency": currency });
                Some(if spot.as_money { amount } else { merge_text(&amount, None).map_or(amount, Value::String) })
            }
            _ if units.is_some() => Some(num_value(micros / 1e6)),
            _ => value,
        }
    })
}

pub fn given_by<'a>(log: &'a [Value], step_id: &str) -> Option<&'a Value> {
    let given = log.iter().filter(|entry| entry.get("stepId").is_some_and(Value::is_null)).filter_map(|entry| entry.get("output")).filter_map(Value::as_array).flatten();
    given.chain(log).filter(|entry| s(entry, "stepId") == Some(step_id)).last()
}

fn with_log(reads: &Reads, log_held: Arc<[Value]>) -> (Values, Untrusted) {
    let values = amounts_told(reads.values.clone(), &reads.facts, reads.money.clone(), (*reads.words).as_ref());
    let custom = reads.custom.clone();
    let visitor = reads.visitor.clone();
    let from_trigger = reads.from_trigger.clone();
    let words = reads.words.clone();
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
            given_by(&log, id).is_some_and(|entry| entry.get("visitorData") == Some(&Value::Bool(true)))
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
        if custom_value_field(name) && owner_part(name).is_none() {
            return custom(name, spot).map(Value::String);
        }
        let worded = |value: Option<Value>| match (&*words, spot, value) {
            (Some(words), Some(spot), Some(value)) if !spot.is_raw() => Some(words.say(&value, None).filter(|text| !text.is_empty()).map_or(value, Value::String)),
            (_, _, value) => value,
        };
        if !name.starts_with("steps.") {
            let value = values(name, spot);
            let value = if name.starts_with("trigger.") { worded(value) } else { value };
            return if linked { in_link(name, value) } else { value };
        }
        let mut parts = name.split('.');
        parts.next();
        let step_id = parts.next().unwrap_or("");
        let path: Vec<&str> = parts.collect();
        let answered = given_by(&log_held, step_id).and_then(|l| l.get("output"));
        let value = worded(own_path(answered, &path));
        if linked { in_link(name, value) } else { value }
    });
    let values: Values = match reads.told.clone() {
        Some(told) => Arc::new(move |name: &str, spot: Option<&MergeSpot>| with_steps(name, spot).filter(|_| told(name))),
        None => with_steps,
    };
    (values, untrusted)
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

async fn values_of(ctx: &Ctx, row: &EnrollmentRow, facts: &Obj, record: &Obj, contact_id: Option<String>, of_contact: Option<Values>, named: &[String]) -> Result<Values, Error> {
    let place = tenant_place(&ctx.tenant)?;
    let own = Value::Object(record.clone());
    let kind = row.record_kind.clone().filter(|_| named.iter().any(|n| n.starts_with("record.") && n != "record.id"));
    let (words, types) = match &kind {
        None => (None, HashMap::new()),
        Some(kind) => {
            let db = db_of(ctx)?;
            let types: HashMap<String, String> = load_fields(db, &place, Some(kind), LoadFields::default()).await?.into_iter().map(|d| (d.key, d.type_)).collect();
            (Some(MergeWords::load(db, &place, &[&own]).await?), types)
        }
    };
    let facts = Value::Object(facts.clone());
    Ok(Arc::new(move |name: &str, spot: Option<&MergeSpot>| -> Option<Value> {
        if let Some(path) = name.strip_prefix("trigger.") {
            return own_path(Some(&facts), &path.split('.').collect::<Vec<_>>());
        }
        if let Some(path) = name.strip_prefix("record.") {
            let path = path.strip_prefix("fields.").unwrap_or(path);
            let parts: Vec<&str> = path.split('.').collect();
            let value = own_path(Some(&own), &parts).filter(|v| !v.is_null()).or_else(|| own_path(own.get("fields"), &parts)).filter(|v| !v.is_null())?;
            let said = words.as_ref().filter(|_| spot.is_some_and(|spot| !spot.is_raw())).and_then(|words| words.say(&value, types.get(path).map(String::as_str)));
            return Some(said.map_or(value, Value::String));
        }
        match &of_contact {
            Some(values) => values(name, spot),
            None if name.starts_with("contact.") => contact_id.as_ref().and_then(|id| contact_merge_value(Some(&json!({ "id": id })), name)).filter(|v| !v.is_null()),
            None => None,
        }
    }))
}

fn reads_record(step: &Value) -> bool {
    READS_RECORD.contains(&kind_of(step))
        || (kind_of(step) == "ai" && step.get("source").is_some_and(truthy))
        || merge_fields(step).iter().any(|name| name.starts_with("record.") || name.starts_with("contact.") || owner_part(name).is_some())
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

fn waited(run: &StepRun) -> bool {
    run.log.iter().any(|entry| {
        entry.get(WAITED).is_some() || (s(entry, "outcome") == Some("waiting") && s(entry, "stepId").and_then(|id| step_of(&run.pinned.definition, id)).is_some_and(|step| kind_of(step) == "wait"))
    })
}

async fn run_step(run: &mut StepRun, step: &Value) -> Result<Done, Error> {
    let next = next_of(step);
    let plain_here = |outcome: &str, reason: Option<String>| plain(next, outcome, reason);
    if is_disabled(step) {
        return Ok(plain_here("switched-off", Some("The step is switched off.".to_owned())));
    }
    if reaches_contact(step) && run.facts.get("tellContact") == Some(&Value::Bool(false)) && !waited(run) {
        return Ok(Done { stops: if has_branches(step) { Some(true) } else { None }, ..plain_here("switched-off", Some("Whoever changed the appointment chose not to tell the Contact.".to_owned())) });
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
            if let Some(refused) = WalletRefused::of(&error)
                && pays_wallet(step)
                && (kind_of(step) != "tool" || run.pinned.windows.as_ref().is_some_and(|w| w.contains(&window_id(id_of(step)))))
            {
                return Ok(wallet_wait(id_of(step), refused.code.as_deref(), &refused.message, timed_now()));
            }
            if let Some(refused) = Refused::of(&error) {
                return Ok(Done { setup: refused.setup, refused: true, stops: if has_branches(step) { Some(true) } else { None }, ..plain_here("skipped", Some(refused.message)) });
            }
            Err(error)
        }
    }
}

async fn step_body(run: &mut StepRun, step: &Value) -> Result<Done, Error> {
    if kind_of(step) == "send"
        && let Some(late) = late_send(run, step).await?
    {
        return Ok(late);
    }
    if run.check {
        return said_body(run, step).await;
    }
    if run.unproven {
        let mut step = step.clone();
        if kind_of(&step) == "tool" {
            step["input"]["unproven"] = json!(true);
        }
        let step = &step;
        let said = if kind_of(step) == "tool" { &step["input"] } else { step };
        let files = said["mediaFileIds"].as_array().is_some_and(|files| !files.is_empty());
        if s(said, "body").is_some_and(|body| js_trim(&render(body, &*run.values, false)).is_empty()) && kind_of(step) != "interactive" && !files {
            return Err(Refused { message: UNPROVEN.to_owned(), setup: false, code: String::new() }.into_error());
        }
        return said_body(run, step).await;
    }
    let said = step_to_say(step, &*run.values).map_err(|empty| Refused { message: empty_merge_fields_words(&empty), setup: false, code: String::new() }.into_error())?;
    let mut done = said_body(run, &said.step).await?;
    let went = done.outcome != "skipped" && done.outcome != "failed" && done.waiting.get("kind").and_then(Value::as_str) != Some("send-window");
    if !went {
        done.without.clear();
        return Ok(done);
    }
    done.without.extend(said.without);
    done.without.sort();
    done.without.dedup();
    if !done.without.is_empty() {
        done.reason = Some(done.reason.into_iter().chain([went_without_words(&done.without)]).collect::<Vec<_>>().join(" "));
    }
    Ok(done)
}

async fn said_body(run: &mut StepRun, step: &Value) -> Result<Done, Error> {
    let ctx = &run.ctx;
    let row = &run.row;
    let next = next_of(step);
    let plain_here = |outcome: &str, reason: Option<String>| plain(next, outcome, reason);
    let planning = Planning { ctx: ctx.clone(), record: run.record.clone(), contact: run.contact.clone(), contact_id: run.contact_id.clone(), values: run.values.clone(), untrusted: run.untrusted.clone(), facts: run.facts.clone(), row: PlanRow::of(row), run: row.clone(), pinned: run.pinned.clone() };
    if let Some(plan) = plan_of(&planning, step).await? {
        let plan = while_due(run, step, plan);
        return perform(run, step, plan).await;
    }
    match kind_of(step) {
        "copy-contact" => Err(refuse("Copy Contact must run as the explicit step of a published Account workflow.", true)),
        "wait" => {
            let seconds = wait_seconds(step);
            if seconds > 0.0 {
                let amount = step.get("for").and_then(|f| f.get("amount")).and_then(Value::as_f64);
                let walled = waits_days(step) && step.get("for").is_some() && run.pinned.until_timers.as_ref().is_some_and(|t| t.contains(&timer_id(id_of(step))));
                if walled && let Some(amount) = amount {
                    let zone = window_zone(ctx, &run.contact, &run.pinned).await?;
                    let at = days_later(ctx.now(), amount as i64, &zone);
                    let until = iso_ms(at);
                    let words = format!("Waits {} {}, until {}.", number_string(amount), if amount == 1.0 { "day" } else { "days" }, in_words(at, &zone));
                    return Ok(Done {
                        output: json!({ "until": until, "zone": zone }),
                        waiting: json!({ "kind": "wait", "until": until, "reason": words, "requestId": null }),
                        until: Some(until.clone()),
                        ..plain_here("waiting", Some(words.clone()))
                    });
                }
                let at = ctx.now() + (seconds * 1000.0) as i64;
                let until = iso_ms(at);
                let zone = window_zone(ctx, &run.contact, &run.pinned).await?;
                let when = in_words(at, &zone);
                return Ok(Done { output: json!({ "zone": zone }), waiting: json!({ "kind": "wait", "until": until, "reason": format!("Waiting until {when}."), "requestId": null }), ..plain_here("waiting", Some(format!("Waits until {when}."))) });
            }
            if waits_in_place(step) {
                return wait_for(run, step).await;
            }
            let base = plain_here("done", Some("No wait.".to_owned()));
            Ok(match path_of(step, met_path(step)) {
                Some(first) => Done { branch: s(first, "id").map(str::to_owned), next: next_of(first).map(str::to_owned), ..base },
                None => base,
            })
        }
        "drip" => drip(run, step).await,
        "approval" => approval(run, step).await,
        "interactive" => interactive(run, step).await,
        "goal" => goal(run, step).await,
        "loop" => Ok(loop_(run, step)),
        "formatter" => formatter(run, step).await,
        "if-else" => if_else(run, step).await,
        "split" | "ab-test" => Ok(split(run, step)),
        "router" => Ok(router(run, step)),
        "webhook" => webhook(run, step).await,
        "comment-reply" => comment_reply(run, step).await,
        "channel-window" => channel_window(run, step).await,
        "workflow" => {
            let targets = targets_of(ctx, &PlanRow::of(row), run.contact_id.as_deref(), step.get("target")).await?;
            other_workflows(run, step, &targets).await
        }
        ANSWER => {
            let said = |value: &Value| match render_deep(value, &*run.values) {
                Value::String(said) => said,
                Value::Null => String::new(),
                other => stringify(&other),
            };
            let rows: Vec<Value> = step["rows"].as_array().into_iter().flatten().map(|row| json!({ "name": row["name"], "value": said(&row["value"]) })).collect();
            Ok(Done { output: json!({ "worked": step["worked"], "answer": rows }), ..plain_here("done", None) })
        }
        "goto" => Ok(Done { next: s(step, "target").map(str::to_owned), ..plain_here("done", None) }),
        "find-opportunity" => find_opportunity(run, step).await,
        "charge" => charge_step(run, step).await,
        "call" => call_step(run, step).await,
        "ai-call" => ai_call_step(run, step).await,
        "app-action" => app_action(ctx, row, step, &run.values).await,
        "phone-menu" => {
            let Some(visit) = menu_visit(row, &run.pinned.definition) else {
                return Err(refuse("Only a run a phone menu choice started can send its call on.", false));
            };
            let lost = lacked_right(ctx, &Scope { account_id: row.account_id.clone(), sub_account_id: Some(row.sub_account_id.clone()) }, step, false).await?;
            if let Some(lost) = lost {
                return Err(refuse(format!("The workflow may no longer {}.", right_words(&lost.0, lost.1)), true));
            }
            let option = step.get("transferTo").and_then(|t| t.get("option")).cloned().unwrap_or(Value::Null);
            let input = with_key(visit, "option", option);
            match ctx.tools().call("calls.fallback", input.clone()).await? {
                CallResult::Ok { data, .. } => Ok(Done { input, output: data, ..plain_here("done", None) }),
                CallResult::Err(error) => Ok(Done { refused: true, input, ..plain_here("skipped", Some(error.message)) }),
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
    let db = db_of(ctx)?;
    let place = Place { sub_account_id: row.sub_account_id.clone(), account_id: row.account_id.clone() };
    let mut ids: Vec<String> = Vec::new();
    let mut said: Vec<String> = Vec::new();
    let mut add = |id: &str| {
        if !ids.iter().any(|i| i == id) {
            ids.push(id.to_owned());
        }
    };
    for to in step.get("to").and_then(Value::as_array).cloned().unwrap_or_default() {
        match &to {
            Value::String(t) if t == "owner" => {
                match record.get("ownerId") {
                    Some(Value::String(owner)) if user_in_sub_account(db, &place, owner).await?.ok => add(owner),
                    _ => {
                        for id in owners_and_admins(db, &place).await? {
                            add(&id);
                        }
                        said.push("Nobody who works here owns the Record, so the business's Owner and Admins were told.".to_owned());
                    }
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
    let found = match &row.record_id {
        None => None,
        Some(record_id) => find_records(db, &place, std::slice::from_ref(record_id), false).await?.get(record_id).cloned(),
    };
    let mut user_ids: Vec<String> = Vec::new();
    let mut names: HashMap<String, String> = HashMap::new();
    let mut left: Vec<String> = Vec::new();
    for id in &ids {
        let user = user_in_sub_account(db, &place, id).await?;
        names.insert(id.clone(), user.name.clone());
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
    let not_notified = (!left.is_empty()).then(|| format!("Not notified: {}.", left.join("; ")));
    if user_ids.is_empty() {
        return Ok(Done { refused: not_notified.is_some(), ..plain(next, "skipped", Some(not_notified.unwrap_or_else(|| "Nobody to notify: the Record has no followers.".to_owned()))) });
    }
    let mut shown: Vec<(String, Vec<String>, String, String)> = Vec::new();
    for id in &user_ids {
        let reader = reader_as(ctx, Principal::new(PrincipalKind::User, id.clone()), "notifications.list").await?;
        let hides: Arc<dyn Fn(&str) -> bool + Send + Sync> = match &reader {
            None => Arc::new(|_: &str| true),
            Some(reader) => merge_fields_hidden_from(reader, row, run.contact_id.as_deref()).await?,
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
    let mut inputs: Vec<Value> = shown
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
    let mut sent: Vec<Value> = Vec::new();
    for input in &inputs {
        let first = input.get("userIds").and_then(|u| u.get(0)).and_then(Value::as_str).unwrap_or("");
        let key = if inputs.len() == 1 { id_of(step).to_owned() } else { format!("{}.{first}", id_of(step)) };
        let out = act(ctx, "notifications.send", input.clone(), &key, None, None).await?;
        if let Some(list) = out.get("notifications").and_then(Value::as_array) {
            sent.extend(list.iter().cloned());
        }
    }
    let order = |n: &Value| -> i64 {
        let user = n.get("userId").and_then(Value::as_str).unwrap_or("");
        user_ids.iter().position(|u| u == user).map_or(-1, |p| p as i64)
    };
    sent.sort_by_key(order);
    let name_of = |n: &Value| names.get(s(n, "userId").unwrap_or("")).cloned().unwrap_or_default();
    let off = sent.iter().filter(|n| n.get("off") == Some(&Value::Bool(true))).map(|n| format!("{} turned this kind of Notification off in the app and by email.", name_of(n)));
    let not_texted = sent
        .iter()
        .filter(|n| n.pointer("/sms/status").and_then(Value::as_str).is_some_and(|status| status != "queued"))
        .map(|n| format!("Not texted to {}: {}", name_of(n), n.pointer("/sms/detail").and_then(Value::as_str).unwrap_or("")));
    let why = said.into_iter().chain(not_notified).chain(off).chain(not_texted).collect::<Vec<String>>().join(" ");
    let input = if inputs.len() == 1 { inputs.remove(0) } else { Value::Array(inputs) };
    Ok(Done { input, output: json!({ "notifications": sent }), ..plain(next, "done", (!why.is_empty()).then_some(why)) })
}

async fn code_step(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let ctx = &run.ctx;
    let row = &run.row;
    let next = next_of(step);
    let inputs = render_deep(step.get("inputs").unwrap_or(&Value::Null), &handed_on(&*run.values));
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
        for_agent: row.about.as_deref().is_some_and(|about| about.starts_with("tool:")),
    };
    let scope = Scope { account_id: row.account_id.clone(), sub_account_id: run.pinned.sub_account_id.clone() };
    let (outputs, error, printed) = match run_code_step(ctx, &scope, step, inputs.as_object().cloned().unwrap_or_default(), options).await {
        Ok(outcome) => (if outcome.run.ok { outcome.run.outputs.map(Value::Object).unwrap_or(Value::Null) } else { Value::Null }, outcome.run.error, outcome.run.printed),
        Err(error) => {
            let Some(failed) = CodeStepError::of(&error) else { return Err(error) };
            if let Some((code, _)) = &failed.wallet_refused {
                return Ok(wallet_wait(id_of(step), Some(code), &failed.message, timed_now()));
            }
            (Value::Null, Some(failed.message), Vec::new())
        }
    };
    if let Some(error) = error {
        let failure = path_of(step, "failure");
        let leads = |path: &str| path_of(step, path).and_then(next_of);
        let handled = leads("failure").is_some_and(|to| leads("success") != Some(to)) && unreadable_code(step).is_none();
        let base = Done { input: inputs, printed: Some(printed), ..plain(next, if handled { "branched" } else { "failed" }, Some(error)) };
        return Ok(match failure {
            Some(failure) => Done { branch: s(failure, "id").map(str::to_owned), next: next_of(failure).map(str::to_owned), ..base },
            None => Done { engine_branch: Some(HELD.on.to_owned()), ..base },
        });
    }
    let success = path_of(step, "success");
    let mine = format!("steps.{}.", id_of(step));
    let missed = outputs.as_object().is_none_or(Map::is_empty) && steps_of(&run.pinned.definition).iter().any(|other| merge_fields(other).iter().any(|field| field.starts_with(&mine)));
    let blank = missed.then(|| "The code returned nothing, so what later steps read from it is blank.".to_owned());
    let base = Done { input: inputs, output: outputs, printed: Some(printed), ..plain(next, if success.is_some() { "branched" } else { "done" }, blank) };
    Ok(match success {
        Some(success) => Done { branch: s(success, "id").map(str::to_owned), next: next_of(success).map(str::to_owned), ..base },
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
    if windowed && let Some(shut) = window_wait(ctx, row, run.contact_id.as_deref(), &run.pinned, step, Done::default()).await? {
        return Ok(shut);
    }
    if kind == "voicemail-drop" && let Some(shut) = calling_hours_wait(ctx, run.contact_id.as_deref(), "Voicemail drops go").await? {
        return Ok(crate::tools::windows::opens_again(shut, step, Done::default()));
    }
    let (calls, removes, done) = match plan {
        Plan::Skip(skip) => return Ok(plain(next, "skipped", Some(skip))),
        Plan::Calls { calls, removes, done } => (calls, removes, done),
    };
    hold_removals(ctx, row, step, removes.unwrap_or(0)).await?;
    let each = kind == "update" && calls.len() > 1;
    let (answers, made, mut unsaved) = if row.test {
        let mut work_calls = Vec::new();
        let mut unsaved = Vec::new();
        for call in &calls {
            match filled_call(ctx, &call.tool, call.input.clone(), None).await {
                Ok(filled) => {
                    unsaved.extend(filled.unsaved);
                    work_calls.push(StepCall { input: filled.input, ..call.clone() });
                }
                Err(error) => unsaved.push(refused_among(each, error)?),
            }
        }
        let out = ctx
            .services
            .outside(
                Box::new(move |caller| {
                    Box::pin(async move {
                        let mut answers: Vec<Value> = Vec::new();
                        let mut made: Vec<Value> = Vec::new();
                        let mut unsaved: Vec<String> = Vec::new();
                        for call in &work_calls {
                            let input = match &call.after {
                                Some(after) => after(&answers),
                                None => call.input.clone(),
                            };
                            made.push(json!({ "tool": call.tool, "input": input }));
                            let options = NestedCallOptions {
                                key: Some(call.key.clone()),
                                as_own_action: true,
                                visitor_field_keys: call.visitor_keys.as_deref().and_then(|keys| visitor_keys_written(keys, &input)),
                                ..NestedCallOptions::default()
                            };
                            match call_tool_fitting(&caller, &call.tool, input, None, options).await {
                                Ok((answer, left_out)) => {
                                    answers.push(answer);
                                    unsaved.extend(left_out);
                                }
                                Err(error) => unsaved.push(refused_among(each, error)?),
                            }
                        }
                        Ok(json!({ "answers": answers, "calls": made, "unsaved": unsaved }))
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
        unsaved.extend(out["unsaved"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned));
        (answers, made, unsaved)
    } else {
        let mut answers: Vec<Value> = Vec::new();
        let mut made: Vec<(String, Value)> = Vec::new();
        let mut unsaved: Vec<String> = Vec::new();
        for call in &calls {
            let input = match &call.after {
                Some(after) => after(&answers),
                None => call.input.clone(),
            };
            made.push((call.tool.clone(), input.clone()));
            match act_fitting(ctx, &call.tool, input, None, &call.key, None, call.visitor_keys.as_deref()).await {
                Ok((answer, left_out)) => {
                    answers.push(answer);
                    unsaved.extend(left_out);
                }
                Err(error) => unsaved.push(refused_among(each, error)?),
            }
        }
        (answers, made, unsaved)
    };
    if each && answers.is_empty() {
        return Ok(plain(next, "skipped", joined(&unsaved)));
    }
    let logged: Vec<Value> = answers
        .iter()
        .enumerate()
        .map(|(n, answer)| match calls.get(n).and_then(|c| c.kept.clone()) {
            Some(kept) => kept(answer),
            None => answer.clone(),
        })
        .collect();
    let without: Vec<String> = answers.iter().filter_map(|a| a.get("without")?.as_array()).flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    let finished = match done {
        Some(done) => done(logged).await?,
        None => Done { input: one_or_all(calls.iter().map(|c| c.input.clone()).collect()), output: one_or_all(logged), ..plain(next, "done", None) },
    };
    let partly = finished.partly || !unsaved.is_empty();
    unsaved.splice(0..0, finished.reason.clone());
    let finished = Done { without, reason: joined(&unsaved), partly, ..finished };
    Ok(if row.test { Done { calls: Some(made), ..finished } } else { finished })
}

fn refused_among(each: bool, error: Error) -> Result<String, Error> {
    match Refused::of(&error).filter(|_| each) {
        Some(refused) => Ok(refused.message),
        None => Err(error),
    }
}

async fn charge_amount(ctx: &Ctx, step: &Value) -> Result<Value, Error> {
    let amount = step["amount"].clone();
    if amount.get("field").is_none() {
        return Ok(amount);
    }
    Ok(with_key(amount, "currency", json!(place_currency(db_of(ctx)?, &tenant_place(&ctx.tenant)?).await?)))
}

async fn charge_step(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let ctx = &run.ctx;
    let replaces: Option<usize> = if run.check { waiting_at(&run.log, id_of(step)) } else { None };
    let ended = |id: &str, reason: Option<String>, input: Value, output: Value| -> Done {
        let taken = path_of(step, id);
        let outcome = if id == "failed" && taken.is_none() { "failed" } else { "branched" };
        Done {
            outcome: outcome.to_owned(),
            reason,
            branch: taken.and_then(|t| s(t, "id")).map(str::to_owned),
            input,
            output,
            next: taken.and_then(next_of).map(str::to_owned),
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
            return Ok(ended("unknown", Some("The provider has not confirmed the charge.".to_owned()), entry_input, Value::Null));
        };
        match state.get("settled").and_then(Value::as_str) {
            Some("succeeded") => return Ok(ended("paid", Some("The provider confirmed the charge.".to_owned()), entry_input, json!({ "paymentId": payment_id, "status": "succeeded" }))),
            Some("failed") => {
                let reason = s(&state, "reason").unwrap_or("The charge failed.").to_owned();
                return Ok(ended("failed", Some(reason), entry_input, json!({ "paymentId": payment_id, "status": "failed" })));
            }
            _ => {}
        }
        let until = match state.get("until") {
            Some(Value::String(u)) => date_parse(u).map_or(f64::NAN, |ms| ms as f64),
            _ => 0.0,
        };
        if (ctx.now() as f64) >= until {
            return Ok(ended("unknown", Some("The provider has not confirmed the charge yet.".to_owned()), entry_input, json!({ "paymentId": payment_id, "status": "processing" })));
        }
        return Ok(settling(&payment_id, until, entry_input));
    }
    let Some(contact_id) = &run.contact_id else { return Ok(ended("failed", Some(NO_CONTACT.to_owned()), Value::Null, Value::Null)) };
    let amount_spec = charge_amount(ctx, step).await?;
    let amount = if let Some(field) = amount_spec.get("field") {
        let field = crate::js::string(Some(field));
        let held = crate::js::number((run.values)(&format!("record.fields.{field}"), None).as_ref());
        if !held.is_finite() || held <= 0.0 {
            return Ok(ended("failed", Some(format!("The field {field} holds no amount to charge.")), Value::Null, Value::Null));
        }
        json!({ "amountMicros": num_value((held * 1_000_000.0).round()), "currency": amount_spec.get("currency").cloned().unwrap_or(Value::Null) })
    } else {
        json!({ "amountMicros": amount_spec.get("amountMicros").cloned().unwrap_or(Value::Null), "currency": amount_spec.get("currency").filter(|c| !c.is_null()).cloned().unwrap_or(json!("USD")) })
    };
    let mut input = Map::new();
    input.insert("contactId".into(), json!(contact_id));
    input.insert("amount".into(), amount);
    if let Some(description) = step.get("description") {
        input.insert("description".into(), json!(render(description.as_str().unwrap_or(""), &*run.values, false)));
    }
    let input = Value::Object(input);
    let result = ctx.tools().call_with("payments.cards.charge", input.clone(), NestedCallOptions { key: Some(id_of(step).to_owned()), as_own_action: true, ..NestedCallOptions::default() }).await?;
    let error = match result {
        CallResult::Ok { data, .. } => {
            match data.get("status").and_then(Value::as_str) {
                Some("succeeded") => return Ok(ended("paid", None, input, data)),
                Some("failed") => return Ok(ended("failed", Some("The charge failed.".to_owned()), input, data)),
                _ => {}
            }
            if let Some(Value::String(payment_id)) = data.get("id") {
                let until = ctx.now() + CHARGE_SETTLE_MS;
                return Ok(Done { output: json!({ "paymentId": payment_id, "until": iso_ms(until), "payment": data }), ..settling(payment_id, until as f64, input) });
            }
            return Ok(ended("unknown", Some("The provider has not confirmed the charge yet.".to_owned()), input, data));
        }
        CallResult::Err(error) => error,
    };
    if error.code == ErrorCode::InvalidInput {
        let no_card = error.fields.clone().unwrap_or_default().iter().any(|f| f.path == "contactId");
        let reason = if no_card { "The Contact has no saved payment method.".to_owned() } else { error.message.clone() };
        return Ok(ended("failed", Some(reason), input, Value::Null));
    }
    let message = error.message.clone();
    data_of(CallResult::Err(error))?;
    Ok(ended("failed", Some(message), input, Value::Null))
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
    let taking = |id: &str, reason: Option<String>| -> Done {
        let taken = path_of(step, id);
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
        return Ok(Done { refused: true, outcome: "skipped".to_owned(), branch: None, next: None, stops: Some(true), ..taking("user-no-answer", Some("The Record has no owner to ring first, so nobody was called.".to_owned())) });
    };
    let Some(contact_id) = &run.contact_id else {
        return Ok(Done { refused: true, outcome: "skipped".to_owned(), stops: Some(true), ..taking("no-answer", Some(NO_CONTACT.to_owned())) });
    };
    let input = json!({
        "contactId": contact_id,
        "channelAccountId": step.get("channelAccountId").cloned().unwrap_or(Value::Null),
        "ringFirst": user,
        "detectVoicemail": step.get("detectVoicemail").cloned().unwrap_or(Value::Null),
        "purpose": if run.pinned.type_.is_empty() { "marketing".to_owned() } else { run.pinned.type_.clone() },
    });
    let at = Done { replaces: replaced(replaces), ..Done::default() };
    if let Some(shut) = window_wait(ctx, row, run.contact_id.as_deref(), &run.pinned, step, at).await? {
        return Ok(shut);
    }
    let output = act(ctx, "calls.start", input.clone(), &format!("{}.0", id_of(step)), None, None).await?;
    if let Some(unsent) = not_acted(&output) {
        if unsent.wallet.is_some() {
            return Ok(Done { replaces: replaced(replaces), ..wallet_wait(id_of(step), unsent.wallet.as_deref(), &unsent.reason, timed_now()) });
        }
        let done = Done { outcome: "skipped".to_owned(), refused: s(&output, "status") == Some("failed"), reason: Some(unsent.reason), input, output, stops: Some(true), replaces: replaced(replaces), ..Done::default() };
        return Ok(if unsent.setup { cannot_call(done) } else { done });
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

fn cannot_call(done: Done) -> Done {
    let ended = done.reason.clone().filter(|_| done.next.is_none());
    Done { outcome: if ended.is_some() { "failed".to_owned() } else { done.outcome }, setup: true, stops: None, ended, ..done }
}

async fn ai_call_step(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let ctx = &run.ctx;
    let row = &run.row;
    let replaces = if run.check { waiting_at(&run.log, id_of(step)) } else { None };
    let entry = replaces.and_then(|r| run.log.get(r)).cloned();
    let state = entry.as_ref().and_then(|e| e.get("output")).filter(|o| o.is_object() || o.is_array()).cloned().unwrap_or(json!({}));
    let entry_input = entry.as_ref().and_then(|e| e.get("input")).cloned().unwrap_or(Value::Null);
    let taking = |id: &str, reason: Option<String>, input: Value, output: Value| -> Done {
        let taken = path_of(step, id);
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
    let Some(contact_id) = &run.contact_id else {
        return Ok(Done { outcome: "skipped".to_owned(), stops: Some(true), ..taking("failed", Some(NO_CONTACT.to_owned()), Value::Null, none("failed")) });
    };
    let purpose = if run.pinned.type_.is_empty() { "marketing".to_owned() } else { run.pinned.type_.clone() };
    let mut input = Map::new();
    input.insert("id".into(), step.get("agentId").cloned().unwrap_or(Value::Null));
    input.insert("contactIds".into(), json!([contact_id]));
    input.insert("channel".into(), json!("call"));
    input.insert("purpose".into(), json!(purpose));
    if let Some(channel_account_id) = step.get("channelAccountId") {
        input.insert("channelAccountId".into(), channel_account_id.clone());
    }
    let input = Value::Object(input);
    let round = run.log.iter().rev().take(steps_since_wait(&run.log)).find(|entry| s(entry, "stepId") == Some(id_of(step))).is_some_and(|entry| s(entry, "branch") == Some("outside-hours"));
    let leads = !round && path_of(step, "outside-hours").and_then(next_of).is_some();
    let closed = |shut: crate::tools::windows::Shut, input: Value| {
        if leads {
            return taking("outside-hours", Some(shut.reason), input, none("outside-hours"));
        }
        Done { replaces: replaced(replaces), ..crate::tools::windows::opens_again(shut, step, Done::default()) }
    };
    if let Some(shut) = window_shut(ctx, row, run.contact_id.as_deref(), &run.pinned).await? {
        return Ok(closed(shut, input));
    }
    let output = match act(ctx, "live-ai-agents.outbound.start", input.clone(), &format!("{}.0", id_of(step)), None, None).await {
        Ok(output) => output,
        Err(error) => match Refused::of(&error).filter(|refused| refused.setup) {
            Some(refused) => return Ok(cannot_call(taking("failed", Some(refused.message), input, none("failed")))),
            None => return Err(error),
        },
    };
    let call_id = output.get("started").and_then(|s| s.get(0)).and_then(|s| s.get("callId")).and_then(Value::as_str).map(str::to_owned);
    let Some(call_id) = call_id else {
        let skipped = |key: &str| output.get("skipped").and_then(|s| s.get(0)).and_then(|s| s.get(key)).and_then(Value::as_str);
        let why = skipped("reason").unwrap_or("The agent did not call.").to_owned();
        if let Some(code) = wallet_block(skipped("code")) {
            return Ok(Done { replaces: replaced(replaces), ..wallet_wait(id_of(step), Some(&code), &why, timed_now()) });
        }
        if skipped("code") == Some("outside-hours") {
            let shut = calling_hours_wait(ctx, run.contact_id.as_deref(), "This agent calls").await?;
            return Ok(closed(shut.unwrap_or(crate::tools::windows::Shut { until: iso_ms(timed_now()), reason: why }), input));
        }
        let setup = skipped("code") == Some("no-number");
        let done = taking("failed", Some(why), input, none("failed"));
        return Ok(if setup { cannot_call(done) } else { done });
    };
    let until = iso_ms(ctx.now() + CALL_OUTCOME_MS);
    let reason = "Waiting for the AI call to end.";
    Ok(Done {
        outcome: "waiting".to_owned(),
        reason: Some(reason.to_owned()),
        input,
        output: object(vec![("callId", json!(call_id)), ("until", json!(until))]),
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
    let failed = |reason: String, input: Value| -> Done { ended("failed", Some(reason), input, Value::Null) };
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
    let took = |found: bool, reason: Option<String>, input: Value, output: Value| -> Done {
        let base = Done { input, output, ..plain(next, "done", reason) };
        match path_of(step, if found { "found" } else { "none" }) {
            Some(branch) => Done { outcome: "branched".to_owned(), branch: s(branch, "id").map(str::to_owned), next: next_of(branch).map(str::to_owned), ..base },
            None => Done { stops: if has_branches(step) { Some(true) } else { None }, ..base },
        }
    };
    let status = s(step, "status").filter(|st| *st != "any");
    let fits = |found: &Value| ["pipelineId", "stageId"].iter().all(|key| step.get(key).is_none_or(|want| found.get(key) == Some(want))) && status.is_none_or(|want| s(found, "status") == Some(want));
    if let Some(found) = opportunity_started(&run.ctx, &run.facts, contact_of_run(&run.row.record_kind, &run.row.record_id)).await?.filter(fits) {
        return Ok(took(true, None, json!({ "id": found.get("id") }), kept_of(&found)));
    }
    let Some(contact_id) = run.contact_id.clone() else {
        return Ok(took(false, Some("This run has no Contact, so no Opportunity was looked for.".to_owned()), Value::Null, Value::Null));
    };
    let within = ["pipelineId", "stageId"].into_iter().filter_map(|key| Some((key.to_owned(), step.get(key)?.clone()))).collect();
    let (input, deal) = opportunity_on(&run.ctx, &contact_id, within, status).await?;
    Ok(match deal {
        TheirDeal::One(found) => took(true, None, input, kept_of(&found)),
        TheirDeal::Several => took(false, Some(ON_SEVERAL.to_owned()), input, Value::Null),
        TheirDeal::None => took(false, Some("The Contact has no such Opportunity.".to_owned()), input, Value::Null),
    })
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
    let asked = Value::Object(asked);
    let own = NestedCallOptions { as_own_action: true, ..NestedCallOptions::default() };
    let message = ctx.tools().call_with(MESSAGE_READ, asked.clone(), own).await?.data().cloned().unwrap_or_default();
    let unread = message.is_null();
    let known = if unread { ctx.tools().call(MESSAGE_READ, asked).await?.data().cloned().unwrap_or_default() } else { message.clone() };
    let status: Option<String> = if kind_of(step) == "voicemail-drop" {
        known.get("call").and_then(|c| c.get("result")).and_then(Value::as_str).map(str::to_owned)
    } else {
        known.get("status").and_then(Value::as_str).map(str::to_owned)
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
    let (outcome, reason): (&str, Option<String>) = if unread {
        ("done", Some(OUTCOME_UNREAD.to_owned()))
    } else if kind == "comment-reply" && failed_like {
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
    } else {
        ("done", None)
    };
    let without: Vec<String> = entry.get("without").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    let without = (!without.is_empty()).then(|| went_without_words(&without));
    let said = if outcome == "done" && (not_sent.is_some() || without.is_some()) {
        Some([reason, not_sent, without].into_iter().flatten().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" "))
    } else {
        reason
    };
    let mut next = log.clone();
    let mut changed = entry.as_object().cloned().unwrap_or_default();
    changed.insert("at".into(), json!(iso_ms(ctx.now())));
    changed.insert("outcome".into(), json!(outcome));
    changed.insert("reason".into(), json!(said));
    changed.insert("output".into(), shown);
    if failed_like {
        changed.insert(FAULT.into(), json!(REFUSED));
    }
    next[at] = Value::Object(changed);
    Ok(Checked { log: next, outcome: outcome.to_owned(), output: message, branch: SEND_BRANCH.on.to_owned() })
}

async fn save(ctx: &Ctx, row: &EnrollmentRow, log: Vec<Value>, next: Option<String>, waiting: Value, out: Value, ended: Option<&str>) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let (log, next, out) = match (&next, ended, out.get("stepId").is_some_and(Value::is_string)) {
        (None, None, true) if waiting.is_null() => match look_back(ctx, row, &log, &*pinned_of(db, row).await?).await? {
            Some((log, to)) => {
                let mut control = json!({ "goto": to });
                if let Some(skipped) = out.get(STEP_CONTROL).and_then(|c| c.get("skipped")) {
                    control = with_key(control, "skipped", skipped.clone());
                }
                (log, Some(to), with_key(out, STEP_CONTROL, control))
            }
            None => (log, next, out),
        },
        _ => (log, next, out),
    };
    step_errors(ctx, row, &row.log, &log);
    tell_owner(ctx, row, &row.log, &log).await?;
    if !ctx.activity.recorded() {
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
        tables: vec!["workflow_enrollments", "workflow_approval_requests", "workflow_test_runs", "workflows", "workflow_versions"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("An Enrollment a trigger started is ended with workflows.enrollments.remove."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MODULE, action: RoleAction::View },
        platform_calls: [&[ERASURE_READ, ZONE_READ, WEBSITE_EVENT_READ, "calendars.bookings.get", "contacts.get"][..], &NAME_READS].concat(),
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
        tables: vec!["workflow_enrollments", "workflow_attention", "workflow_drip_batches", "workflow_turns"],
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::Workflow, PrincipalKind::WorkflowAiStep],
        permission: Permission { module: MODULE, action: RoleAction::View },
        includes: vec!["apps.get", "settings.get", "contacts.get", "email-templates.get", "calls.fallback", "affiliate-programs.hold", "payments.invoices.awaited", "memberships.visits.list", "custom-values.list", "phone-numbers.list", SEND_LIMIT_CHECK, SEND_WINDOW_CHECK, VERIFY_NEEDED, MESSAGE_READ],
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
        includes: vec![ZONE_READ],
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
        includes: vec!["custom-values.list", "email-templates.get", "phone-numbers.list", VERIFY_NEEDED],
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
