// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::context::{CallResult, CheckFor, CheckedFor, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::kit::{NamedBy, PathPart, named_ids};
use madops_base::record::fields::{LoadFields, load_fields};
use madops_base::record::kinds::{kind_in, kind_spec};
use madops_base::record::merge::MergeSpot;
use madops_base::record::merge_fields::{contact_merge_field, merge_key, unknown_merge_fields};
use madops_base::record::references::{FindReference, ObjectReference, ReferenceLookup, unresolved_references};
use madops_base::record::state::{UndoPlace, find_records};
use madops_base::record::Place;
use madops_base::tool::{RoleAction, Tool};
use madops_base::z::bounding_dates;
use madops_base::words::right_in_words;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::catalogue::{POST_APPROVAL_TOOL, fact_path_of, step_rights, tools_of_step, trigger_refs, untrusted_field};
use crate::definition::{Reference, adds_without_pause, conditions, merge_fields, problem, references, render_deep, steps_of, triggers_of};
use crate::program::ai_tool_of;
use crate::store::{Scope, parse_definition_value};
use crate::timed::{next_scheduled, once_date, options_of, place_zone_of, workflow_zone};
use crate::tools::acting::{BookingStart, GIVEN_TIME_FORMS, booking_start};
use crate::tools::common::{catalogue, closed_tool_reason, field_keys_of, may_do, place_of};

const FORM_READER: &str = "sites.forms.get";

fn reader(field: &str) -> Option<&'static str> {
    Some(match field {
        "calendarId" => "calendars.get",
        "pipelineId" => "pipelines.get",
        "productId" => "payments.products.get",
        "formId" | "surveyId" | "quizId" => FORM_READER,
        "labelId" => "records.link-labels.get",
        "templateId" | "emailTemplateId" => "email-templates.get",
        "mediaFileIds" => "media.files.get",
        "smartListId" => "records.smart-lists.get",
        "courseId" => "memberships.courses.get",
        "offerId" => "memberships.offers.get",
        "groupId" => "memberships.communities.get",
        _ => return None,
    })
}

fn tool_lookup(tool: &str) -> ReferenceLookup {
    ReferenceLookup::Tool { tool: tool.to_owned(), input: None, found: None, next: None }
}

fn listed(tool: &str, list: &'static str, found: fn(&Value, &str, &str) -> bool) -> ReferenceLookup {
    ReferenceLookup::Tool {
        tool: tool.to_owned(),
        input: Some(Arc::new(|_: &str| Map::new())),
        found: Some(Arc::new(move |data: &Value, id: &str| found(data, list, id))),
        next: None,
    }
}

fn list_of<'a>(data: &'a Value, key: &str) -> Vec<&'a Value> {
    data.get(key).and_then(Value::as_array).map(|l| l.iter().collect()).unwrap_or_default()
}

fn has_id(data: &Value, list: &str, id: &str) -> bool {
    list_of(data, list).iter().any(|item| item.get("id").and_then(Value::as_str) == Some(id))
}

fn certificate_templates() -> ReferenceLookup {
    listed("memberships.certificates.templates.list", "templates", has_id)
}

fn affiliate_campaign() -> ReferenceLookup {
    tool_lookup("affiliate-programs.get")
}

fn badges() -> ReferenceLookup {
    listed("memberships.badges.list", "badges", has_id)
}

fn pipeline_stage() -> ReferenceLookup {
    listed("pipelines.list", "pipelines", |data, list, id| list_of(data, list).iter().any(|p| list_of(p, "stages").iter().any(|s| s.get("id").and_then(Value::as_str) == Some(id))))
}

fn private_channel() -> ReferenceLookup {
    listed("memberships.communities.list", "communities", |data, list, id| {
        list_of(data, list).iter().any(|g| list_of(g, "channels").iter().any(|c| c.get("id").and_then(Value::as_str) == Some(id) && c.get("kind").and_then(Value::as_str) == Some("private")))
    })
}

fn live_agent() -> ReferenceLookup {
    tool_lookup("live-ai-agents.get")
}

fn course_part(part: &'static str) -> ReferenceLookup {
    let found: fn(&Value, &str, &str) -> bool = if part == "module" {
        |data, list, id| list_of(data, list).iter().any(|c| list_of(c, "modules").iter().any(|m| m.get("id").and_then(Value::as_str) == Some(id)))
    } else {
        |data, list, id| list_of(data, list).iter().any(|c| list_of(c, "modules").iter().any(|m| list_of(m, "lessons").iter().any(|l| l.get("id").and_then(Value::as_str) == Some(id))))
    };
    listed("memberships.courses.list", "courses", found)
}

fn paged(tool: &str, list: &'static str) -> ReferenceLookup {
    ReferenceLookup::Tool {
        tool: tool.to_owned(),
        input: Some(Arc::new(|_: &str| {
            let mut m = Map::new();
            m.insert("limit".into(), json!(100));
            m
        })),
        found: Some(Arc::new(move |data: &Value, id: &str| has_id(data, list, id))),
        next: Some(Arc::new(|data: &Value| match data.get("cursor") {
            Some(Value::String(cursor)) => {
                let mut m = Map::new();
                m.insert("limit".into(), json!(100));
                m.insert("cursor".into(), json!(cursor));
                Some(m)
            }
            _ => None,
        })),
    }
}

fn course_part_trigger(kind: &str) -> Option<&'static str> {
    match kind {
        "module.started" | "module.completed" => Some("module"),
        "lesson.started" => Some("lesson"),
        _ => None,
    }
}

pub async fn course_module_problems(ctx: &Ctx, scope: &Scope, definition: &Value) -> Result<Vec<Value>, Error> {
    struct Named {
        trigger_id: String,
        part: &'static str,
        course_id: String,
        part_id: String,
    }
    let named: Vec<Named> = triggers_of(definition)
        .iter()
        .filter_map(|trigger| {
            let part = course_part_trigger(trigger.get("kind").and_then(Value::as_str).unwrap_or(""))?;
            let options = options_of(trigger);
            let course_id = options.get("courseId").and_then(Value::as_str)?.to_owned();
            let part_id = options.get(if part == "module" { "moduleId" } else { "lessonId" }).and_then(Value::as_str)?.to_owned();
            (!course_id.is_empty() && !part_id.is_empty()).then(|| Named { trigger_id: trigger.get("id").and_then(Value::as_str).unwrap_or("").to_owned(), part, course_id, part_id })
        })
        .collect();
    if named.is_empty() {
        return Ok(Vec::new());
    }
    let read = ctx.tools().call("memberships.courses.list", json!({})).await?;
    let CallResult::Ok { data, .. } = read else { return Ok(Vec::new()) };
    let courses: Vec<Value> = data.get("courses").and_then(Value::as_array).cloned().unwrap_or_default();
    let parts_of = |course: &Value, part: &str| -> Vec<Value> {
        let modules: Vec<Value> = course.get("modules").and_then(Value::as_array).cloned().unwrap_or_default();
        if part == "module" { modules } else { modules.iter().flat_map(|m| m.get("lessons").and_then(Value::as_array).cloned().unwrap_or_default()).collect() }
    };
    let id_of = |v: &Value| v.get("id").and_then(Value::as_str).map(str::to_owned);
    let name_of = |v: &Value| v.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
    let mut sees: Option<bool> = None;
    let mut out: Vec<Value> = Vec::new();
    for n in named {
        let course = courses.iter().find(|c| id_of(c).as_deref() == Some(n.course_id.as_str()));
        let holder = courses.iter().find(|c| parts_of(c, n.part).iter().any(|p| id_of(p).as_deref() == Some(n.part_id.as_str())));
        let found = holder.and_then(|h| parts_of(h, n.part).into_iter().find(|p| id_of(p).as_deref() == Some(n.part_id.as_str())));
        let (Some(course), Some(holder), Some(found)) = (course, holder, found) else { continue };
        if id_of(holder) == id_of(course) {
            continue;
        }
        if sees.is_none() {
            sees = Some(may_do(ctx, scope, "memberships", RoleAction::View).await?);
        }
        let part = n.part;
        let message = if sees == Some(true) {
            format!(
                "The {part} {} is in the course {}, not in {}, the course this trigger names, so it can never start; choose a {part} of {}.",
                name_of(&found),
                name_of(holder),
                name_of(course),
                name_of(course)
            )
        } else {
            format!("The {part} this trigger names is in another course, not in the course it names, so it can never start; choose a {part} of the course it names.")
        };
        out.push(problem(None, Some(&n.trigger_id), format!("definition.triggers.{}.options.{}", n.trigger_id, if part == "module" { "moduleId" } else { "lessonId" }), message));
    }
    Ok(out)
}

fn trigger_reader(kind: &str, field: &str) -> Option<ReferenceLookup> {
    Some(match (kind, field) {
        ("certificate.issued", "templateId") => certificate_templates(),
        ("badge.awarded", "badgeId") => badges(),
        ("affiliate.sale" | "affiliate.referral" | "affiliate.enrolled", "programId") => affiliate_campaign(),
        ("review.received", "sourceId") => tool_lookup("review-sources.get"),
        ("trigger-link.clicked", "linkId") => tool_lookup("links.get"),
        ("channel.access-granted" | "channel.access-revoked", "channelId") => private_channel(),
        ("opportunity.stage-entered" | "opportunity.stale", "stageId") => pipeline_stage(),
        ("call.ended" | "ai-agent.handed-off" | "ai-agent.followed-up", "agentId") => live_agent(),
        ("phone-menu.reached", "ivrId") => paged("ivr.list", "menus"),
        ("module.started" | "module.completed", "moduleId") => course_part("module"),
        ("lesson.started", "lessonId") => course_part("lesson"),
        _ => return None,
    })
}

fn step_reader(kind: &str, field: &str) -> Option<ReferenceLookup> {
    Some(match (kind, field) {
        ("review-request", "sourceId") => ReferenceLookup::Tool {
            tool: "review-sources.get".to_owned(),
            input: None,
            found: Some(Arc::new(|data: &Value, _: &str| data.get("status").and_then(Value::as_str) == Some("connected"))),
            next: None,
        },
        ("review-request", "collectorId") => ReferenceLookup::Tool {
            tool: "testimonials.collectors.get".to_owned(),
            input: None,
            found: Some(Arc::new(|data: &Value, _: &str| data.get("status").and_then(Value::as_str) == Some("published"))),
            next: None,
        },
        ("affiliate", "campaignId") => affiliate_campaign(),
        ("affiliate", "affiliateId") => tool_lookup("affiliates.get"),
        ("badge", "badgeId") => badges(),
        ("channel-access", "channelId") => private_channel(),
        ("tool", "keepId" | "mergeId") => tool_lookup("contacts.get"),
        ("voicemail-drop", "recordingId") => paged("voicemail-drops.recordings.list", "recordings"),
        _ => return None,
    })
}

pub const TRIGGER_OPTION_READS: [&str; 14] = [
    "memberships.certificates.templates.list",
    "memberships.badges.list",
    "affiliate-programs.get",
    "review-sources.get",
    "links.get",
    "memberships.communities.list",
    "pipelines.list",
    "live-ai-agents.get",
    "ivr.list",
    "memberships.courses.list",
    "testimonials.collectors.get",
    "affiliates.get",
    "contacts.get",
    "voicemail-drops.recordings.list",
];

static UUID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("uuid pattern"));

struct OwnFind(&'static str);

#[async_trait]
impl FindReference for OwnFind {
    async fn find(&self, db: &Db, place: &UndoPlace, id: &str) -> Result<bool, Error> {
        let sql = format!("SELECT 1 FROM {} WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND id = $3 AND deleted_at IS NULL", self.0);
        Ok(!db.query(&sql, &[Param::from(&place.account_id), Param::from(place.sub_account_id.clone()), Param::from(id)]).await?.is_empty())
    }
}

struct NeverFound;

#[async_trait]
impl FindReference for NeverFound {
    async fn find(&self, _db: &Db, _place: &UndoPlace, _id: &str) -> Result<bool, Error> {
        Ok(false)
    }
}

fn own_lookup(kind: &str) -> Option<ReferenceLookup> {
    match kind {
        "workflow" => Some(ReferenceLookup::Find(Arc::new(OwnFind("workflows")))),
        "credential" => Some(ReferenceLookup::Find(Arc::new(OwnFind("workflow_credentials")))),
        "user" => Some(ReferenceLookup::Staff),
        _ => None,
    }
}

fn last_field(path: &[Value]) -> Option<String> {
    path.iter().rev().find_map(|p| p.as_str().map(str::to_owned))
}

pub fn lookup_of(kind: &str, trigger_id: Option<&str>, step_id: Option<&str>, path: &[Value], definition: &Value) -> Option<ReferenceLookup> {
    if let Some(own) = own_lookup(kind) {
        return Some(own);
    }
    let field = last_field(path);
    let trigger_kind = trigger_id.and_then(|id| triggers_of(definition).into_iter().find(|t| t.get("id").and_then(Value::as_str) == Some(id))).and_then(|t| t.get("kind").and_then(Value::as_str).map(str::to_owned));
    if let (Some(trigger_kind), Some(field)) = (&trigger_kind, &field)
        && let Some(found) = trigger_reader(trigger_kind, field)
    {
        return Some(found);
    }
    let step_kind = step_id.and_then(|id| steps_of(definition).into_iter().find(|s| s.get("id").and_then(Value::as_str) == Some(id))).and_then(|s| s.get("kind").and_then(Value::as_str).map(str::to_owned));
    if let (Some(step_kind), Some(field)) = (&step_kind, &field)
        && let Some(found) = step_reader(step_kind, field)
    {
        return Some(found);
    }
    if field.as_deref() == Some("templateId") && trigger_id.is_none() {
        return None;
    }
    if field.as_deref() == Some("channelAccountId") {
        return if kind == "channel-account" { None } else { Some(tool_lookup(AD_ACCOUNT_READER)) };
    }
    field.and_then(|f| reader(&f)).map(tool_lookup)
}

const AD_ACCOUNT_READER: &str = "ad-accounts.get";
const CHANNEL_ACCOUNT_READER: &str = "channel-accounts.get";

fn not_connected(status: &str) -> Option<&'static str> {
    match status {
        "disconnected" => Some("is disconnected"),
        "needs-reconnect" => Some("needs reconnecting"),
        "revoked" => Some("had its access revoked by the provider"),
        _ => None,
    }
}

pub async fn disconnected_problems(ctx: &Ctx, definition: &Value) -> Result<Vec<Value>, Error> {
    let mut out: Vec<Value> = Vec::new();
    let mut read: HashMap<String, Option<(String, String)>> = HashMap::new();
    for r in references(definition) {
        let Some(trigger_id) = r.trigger_id.clone() else { continue };
        if !UUID.is_match(&r.value) {
            continue;
        }
        let lookup = lookup_of(&r.kind, r.trigger_id.as_deref(), r.step_id.as_deref(), &r.path, definition);
        let tool = if r.kind == "channel-account" {
            Some(CHANNEL_ACCOUNT_READER.to_owned())
        } else {
            match lookup {
                Some(ReferenceLookup::Tool { tool, .. }) => Some(tool),
                _ => None,
            }
        };
        let Some(tool) = tool.filter(|t| t == CHANNEL_ACCOUNT_READER || t == AD_ACCOUNT_READER) else { continue };
        let key = format!("{tool}\u{0}{}", r.value);
        let account = match read.get(&key) {
            Some(account) => account.clone(),
            None => {
                let found = ctx.tools().call(&tool, json!({ "id": r.value })).await?;
                let account = match found {
                    CallResult::Ok { data, .. } => match (data.get("name"), data.get("status")) {
                        (Some(Value::String(name)), Some(Value::String(status))) => Some((name.clone(), status.clone())),
                        _ => None,
                    },
                    CallResult::Err(_) => None,
                };
                read.insert(key, account.clone());
                account
            }
        };
        let Some((name, status)) = account else { continue };
        let Some(state) = not_connected(&status) else { continue };
        out.push(problem(None, Some(&trigger_id), reference_path(&r), format!("{name} {state}, so this trigger can start nothing; reconnect {name}, then publish again.")));
    }
    Ok(out)
}

pub const EMAIL_TEMPLATE_PIN: &str = "email-template";

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Pin {
    pub kind: String,
    pub id: String,
    pub version: Value,
}

pub async fn pins_of(ctx: &Ctx, definition: &Value) -> Result<Vec<Pin>, Error> {
    let mut pins: Vec<Pin> = Vec::new();
    for step in steps_of(definition) {
        if step.get("disabled").is_some_and(madops_base::js::truthy) || step.get("kind").and_then(Value::as_str) != Some("send") {
            continue;
        }
        let Some(template_id) = step.get("emailTemplateId").and_then(Value::as_str) else { continue };
        if pins.iter().any(|p| p.id == template_id) {
            continue;
        }
        let read = ctx.tools().call("email-templates.get", json!({ "id": template_id })).await?;
        let version = match read {
            CallResult::Ok { data, .. } => data.get("version").cloned(),
            CallResult::Err(_) => None,
        };
        if let Some(Value::Number(version)) = version {
            pins.push(Pin { kind: EMAIL_TEMPLATE_PIN.to_owned(), id: template_id.to_owned(), version: Value::Number(version) });
        }
    }
    Ok(pins)
}

fn path_text(path: &[Value]) -> Vec<String> {
    path.iter()
        .map(|p| match p {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            other => madops_base::z::value_string(other),
        })
        .collect()
}

pub fn reference_path_of(step_id: Option<&str>, trigger_id: Option<&str>, path: &[Value]) -> String {
    let holder = match step_id {
        Some(step_id) => format!("definition.steps.{step_id}"),
        None => format!("definition.triggers.{}", trigger_id.unwrap_or("")),
    };
    let mut parts = vec![holder];
    parts.extend(path_text(path));
    parts.join(".")
}

pub fn reference_path(r: &Reference) -> String {
    reference_path_of(r.step_id.as_deref(), r.trigger_id.as_deref(), &r.path)
}

struct Held {
    object: ObjectReference,
    step_id: Option<String>,
    trigger_id: Option<String>,
}

impl AsRef<ObjectReference> for Held {
    fn as_ref(&self) -> &ObjectReference {
        &self.object
    }
}

pub async fn unresolved_problems(ctx: &Ctx, definition: &Value) -> Result<Vec<Value>, Error> {
    let live: HashSet<String> = steps_of(definition).iter().filter(|s| !s.get("disabled").is_some_and(madops_base::js::truthy)).filter_map(|s| s.get("id").and_then(Value::as_str).map(str::to_owned)).collect();
    let mut refs: Vec<Held> = Vec::new();
    for r in references(definition) {
        if let Some(step_id) = &r.step_id
            && !live.contains(step_id)
        {
            continue;
        }
        if !merge_fields(&Value::String(r.value.clone())).is_empty() {
            continue;
        }
        let Some(lookup) = lookup_of(&r.kind, r.trigger_id.as_deref(), r.step_id.as_deref(), &r.path, definition) else { continue };
        let is_tool = matches!(lookup, ReferenceLookup::Tool { .. });
        let lookup = if !UUID.is_match(&r.value) && !is_tool { ReferenceLookup::Find(Arc::new(NeverFound)) } else { lookup };
        refs.push(Held { object: ObjectReference { path: reference_path(&r), id: r.value.clone(), label: r.label.clone(), lookup }, step_id: r.step_id.clone(), trigger_id: r.trigger_id.clone() });
    }
    Ok(unresolved_references(ctx, &refs)
        .await?
        .into_iter()
        .map(|u| problem(u.reference.step_id.as_deref(), u.reference.trigger_id.as_deref(), u.reference.object.path.clone(), u.message))
        .collect())
}

pub async fn saved_input_problems(ctx: &Ctx, definition: &Value, prefix: &str) -> Result<Vec<FieldProblem>, Error> {
    let mut out: Vec<FieldProblem> = Vec::new();
    let tools = catalogue();
    for (i, step) in steps_of(definition).iter().enumerate() {
        if step.get("disabled").is_some_and(madops_base::js::truthy) {
            continue;
        }
        let kind = step.get("kind").and_then(Value::as_str);
        let saved = if kind == Some("tool") {
            Some((step.get("tool").and_then(Value::as_str).unwrap_or("").to_owned(), step.get("input").cloned().unwrap_or(Value::Null), "input"))
        } else if kind == Some("ai") && step.get("task").and_then(Value::as_str) == Some("agent") && step.get("agent").is_some_and(madops_base::js::truthy) {
            Some((ai_tool_of(step).to_owned(), step.get("agent").cloned().unwrap_or(Value::Null), "agent"))
        } else {
            None
        };
        let Some((tool, input, at)) = saved else { continue };
        let Some(checker) = tools.iter().find(|t| t.name == tool).and_then(|t| t.checked_by) else { continue };
        let read = ctx.tools().call(checker, input).await?;
        let CallResult::Ok { data, .. } = read else { continue };
        for p in data.get("problems").and_then(Value::as_array).cloned().unwrap_or_default() {
            out.push(FieldProblem::new(
                format!("{prefix}.steps.{i}.{at}.{}", p.get("path").and_then(Value::as_str).unwrap_or("")),
                p.get("message").and_then(Value::as_str).unwrap_or("").to_owned(),
            ));
        }
    }
    Ok(out)
}

pub async fn channel_pair_problems(ctx: &Ctx, definition: &Value, prefix: &str) -> Result<Vec<FieldProblem>, Error> {
    let mut pairs: Vec<(String, String, String)> = Vec::new();
    for (i, trigger) in triggers_of(definition).iter().enumerate() {
        let options = options_of(trigger);
        if let (Some(Value::String(channel)), Some(Value::String(id))) = (options.get("channel"), options.get("channelAccountId")) {
            pairs.push((format!("{prefix}.triggers.{i}.options.channelAccountId"), channel.clone(), id.clone()));
        }
    }
    for (i, step) in steps_of(definition).iter().enumerate() {
        if let (Some(Value::String(channel)), Some(Value::String(id))) = (step.get("channel"), step.get("channelAccountId")) {
            pairs.push((format!("{prefix}.steps.{i}.channelAccountId"), channel.clone(), id.clone()));
        }
    }
    let mut out: Vec<FieldProblem> = Vec::new();
    for (path, channel, id) in pairs {
        if !UUID.is_match(&id) || !merge_fields(&Value::String(id.clone())).is_empty() {
            continue;
        }
        let read = ctx.tools().call("channel-accounts.get", json!({ "id": id })).await?;
        let CallResult::Ok { data, .. } = read else { continue };
        let account_channel = madops_base::z::value_string(data.get("channel").unwrap_or(&Value::Null));
        let name = madops_base::z::value_string(data.get("name").unwrap_or(&Value::Null));
        let same = account_channel == channel || (channel == "mms" && account_channel == "sms");
        if !same {
            out.push(FieldProblem::new(path, format!("{name} is a {account_channel} Channel account, not {channel}; choose a {channel} account or the {account_channel} Channel.")));
        }
    }
    Ok(out)
}

pub struct Unknown {
    pub path: String,
    pub step_id: Option<String>,
    pub trigger_id: Option<String>,
    pub message: String,
}

pub async fn unknown_senders(ctx: &Ctx, definition: &Value, prefix: &str) -> Result<Vec<Unknown>, Error> {
    struct One {
        path: String,
        id: String,
        step_id: Option<String>,
        trigger_id: Option<String>,
    }
    let mut named: Vec<One> = Vec::new();
    for (i, trigger) in triggers_of(definition).iter().enumerate() {
        let kind = trigger.get("kind").and_then(Value::as_str).unwrap_or("");
        let other = trigger_refs(kind).iter().any(|r| r.option == "channelAccountId" && r.binding != "channel-account");
        if let Some(Value::String(id)) = options_of(trigger).get("channelAccountId")
            && !other
        {
            named.push(One { path: format!("{prefix}.triggers.{i}.options.channelAccountId"), id: id.clone(), step_id: None, trigger_id: trigger.get("id").and_then(Value::as_str).map(str::to_owned) });
        }
    }
    for (i, step) in steps_of(definition).iter().enumerate() {
        if let Some(Value::String(id)) = step.get("channelAccountId")
            && !step.get("disabled").is_some_and(madops_base::js::truthy)
        {
            named.push(One { path: format!("{prefix}.steps.{i}.channelAccountId"), id: id.clone(), step_id: step.get("id").and_then(Value::as_str).map(str::to_owned), trigger_id: None });
        }
    }
    if let Some(Value::Object(senders)) = definition.get("settings").and_then(|s| s.get("senders")).and_then(|s| s.get("channelAccountIds")) {
        for (channel, id) in senders {
            named.push(One { path: format!("{prefix}.settings.senders.channelAccountIds.{channel}"), id: madops_base::z::value_string(id), step_id: None, trigger_id: None });
        }
    }
    let mut out: Vec<Unknown> = Vec::new();
    let mut read: HashMap<String, bool> = HashMap::new();
    for one in named {
        if !merge_fields(&Value::String(one.id.clone())).is_empty() {
            continue;
        }
        let missing = match read.get(&one.id) {
            Some(missing) => *missing,
            None => {
                let missing = if UUID.is_match(&one.id) {
                    match ctx.tools().call("channel-accounts.get", json!({ "id": one.id })).await? {
                        CallResult::Ok { .. } => false,
                        CallResult::Err(error) => error.code == ErrorCode::NotFound,
                    }
                } else {
                    true
                };
                read.insert(one.id.clone(), missing);
                missing
            }
        };
        if missing {
            out.push(Unknown { message: format!("The Channel account named at {} is not in this Sub-account, or was deleted; choose another.", one.path), path: one.path, step_id: one.step_id, trigger_id: one.trigger_id });
        }
    }
    Ok(out)
}

async fn loops_through_others(db: &Db, scope: &Scope, workflow_id: &str, definition: &Value) -> Result<Vec<Value>, Error> {
    let mut adds: HashMap<String, Vec<String>> = HashMap::new();
    let mut out: Vec<Value> = Vec::new();
    for add in adds_without_pause(definition) {
        if add.workflow_id == workflow_id || !UUID.is_match(&add.workflow_id) {
            continue;
        }
        let mut seen: HashSet<String> = HashSet::new();
        let mut queue: VecDeque<String> = VecDeque::from([add.workflow_id.clone()]);
        let mut loops = false;
        while !loops {
            let Some(id) = queue.pop_front() else { break };
            if !seen.insert(id.clone()) {
                continue;
            }
            let nexts = match adds.get(&id) {
                Some(known) => known.clone(),
                None => {
                    let rows = db
                        .query(
                            "SELECT v.definition FROM workflows w JOIN workflow_versions v ON v.account_id = w.account_id AND v.workflow_id = w.id AND v.number = w.live_version
        WHERE w.account_id = $1 AND w.sub_account_id IS NOT DISTINCT FROM $2 AND w.id = $3 AND w.deleted_at IS NULL AND w.status IN ('published', 'paused')",
                            &[Param::from(&scope.account_id), Param::from(scope.sub_account_id.clone()), Param::from(&id)],
                        )
                        .await?;
                    let found = match rows.first() {
                        Some(row) => adds_without_pause(&parse_definition_value(&row.value("definition"))?).into_iter().map(|a| a.workflow_id).collect(),
                        None => Vec::new(),
                    };
                    adds.insert(id.clone(), found.clone());
                    found
                }
            };
            for next in nexts {
                if next == workflow_id {
                    loops = true;
                } else if UUID.is_match(&next) {
                    queue.push_back(next);
                }
            }
        }
        if loops {
            out.push(problem(
                Some(&add.step_id),
                None,
                format!("definition.steps.{}", add.step_id),
                "This step adds Records to a workflow that adds them back to this one with no wait between, so they would loop without pause; put a wait before this step.",
            ));
        }
    }
    Ok(out)
}

const FORM_OPTIONS: [&str; 3] = ["formId", "surveyId", "quizId"];

async fn missing_questions(ctx: &Ctx, options: &Map<String, Value>, questions: &[String]) -> Result<Vec<String>, Error> {
    if questions.is_empty() {
        return Ok(Vec::new());
    }
    let Some(form_id) = FORM_OPTIONS.iter().filter_map(|o| options.get(*o)).find_map(|v| v.as_str().filter(|s| UUID.is_match(s)).map(str::to_owned)) else { return Ok(Vec::new()) };
    let read = ctx.tools().call(FORM_READER, json!({ "id": form_id })).await?;
    let CallResult::Ok { data, .. } = read else { return Ok(Vec::new()) };
    let keys: Vec<Value> = data.get("fields").and_then(Value::as_array).map(|l| l.iter().map(|f| f.get("key").cloned().unwrap_or(Value::Null)).collect()).unwrap_or_default();
    let name = data.get("name").and_then(Value::as_str).unwrap_or("the form").to_owned();
    Ok(questions
        .iter()
        .filter(|q| !keys.iter().any(|k| k.as_str() == Some(q.as_str())))
        .map(|q| format!("The question {q} is no longer on {name}; choose another question for this trigger's filter."))
        .collect())
}

fn strip_fields(field: &str) -> String {
    field.strip_prefix("fields.").unwrap_or(field).to_owned()
}

fn names_steps_or_trigger(field: &str) -> bool {
    field.starts_with("trigger.") || field.starts_with("steps.")
}

pub async fn looked_up_problems(ctx: &Ctx, scope: &Scope, workflow_id: &str, definition: &Value) -> Result<Vec<Value>, Error> {
    let db = ctx.db()?;
    let mut out: Vec<Value> = Vec::new();
    out.extend(unresolved_problems(ctx, definition).await?);
    out.extend(disconnected_problems(ctx, definition).await?);
    out.extend(course_module_problems(ctx, scope, definition).await?);
    out.extend(loops_through_others(db, scope, workflow_id, definition).await?);
    out.extend(tool_input_references(ctx, definition).await?);
    out.extend(kind_problems(db, scope, definition).await?);
    if scope.sub_account_id.is_some() {
        for u in unknown_senders(ctx, definition, "definition").await? {
            out.push(problem(u.step_id.as_deref(), u.trigger_id.as_deref(), u.path, u.message));
        }
    }
    let keys = field_keys_of(db, scope, "contact").await?;
    for trigger in triggers_of(definition) {
        let trigger_id = trigger.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
        let trigger_kind = trigger.get("kind").and_then(Value::as_str).unwrap_or("").to_owned();
        let at = format!("definition.triggers.{trigger_id}");
        let options = options_of(&trigger);
        let keys_here = match options.get("kind") {
            Some(Value::String(kind)) if kind != "contact" => field_keys_of(db, scope, kind).await?,
            _ => keys.clone(),
        };
        let mut named: Vec<String> = Vec::new();
        if (trigger_kind == "record.field-changed" || trigger_kind == "record.date")
            && let Some(Value::String(field)) = options.get("field")
            && !named.contains(field)
        {
            named.push(field.clone());
        }
        let mut questions: Vec<String> = Vec::new();
        for condition in conditions(trigger.get("filter").unwrap_or(&Value::Null)) {
            match fact_path_of(&trigger_kind, &condition.field) {
                None => {
                    let field = strip_fields(&condition.field);
                    if !named.contains(&field) {
                        named.push(field);
                    }
                }
                Some(fact) => {
                    if let Some(rest) = fact.strip_prefix("answers.") {
                        let question = rest.split('.').next().unwrap_or("").to_owned();
                        if !questions.contains(&question) {
                            questions.push(question);
                        }
                    }
                }
            }
        }
        if let Some(keys_here) = &keys_here {
            for field in &named {
                if !keys_here.contains(field) {
                    out.push(problem(None, Some(&trigger_id), at.clone(), format!("The field {field} no longer exists; choose another field for this trigger.")));
                }
            }
        }
        for message in missing_questions(ctx, &options, &questions).await? {
            out.push(problem(None, Some(&trigger_id), format!("{at}.filter"), message));
        }
    }
    for step in steps_of(definition) {
        if step.get("disabled").is_some_and(madops_base::js::truthy) {
            continue;
        }
        let id = step.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
        let kind = step.get("kind").and_then(Value::as_str).unwrap_or("").to_owned();
        if kind == "copy-contact" {
            let target = step.get("toSubAccountId").and_then(Value::as_str).unwrap_or("").to_owned();
            let reachable = scope.sub_account_id.is_none() && ctx.services.reaches(&target).await?;
            let may_create = reachable
                && matches!(
                    ctx.services.check_for(CheckFor { tool: Some("contacts.create".to_owned()), sub_account_id: Some(Some(target.clone())), ..CheckFor::default() }).await?,
                    CheckedFor::Allow(_)
                );
            if !may_create {
                out.push(problem(
                    Some(&id),
                    None,
                    format!("definition.steps.{id}.toSubAccountId"),
                    if scope.sub_account_id.is_none() { "Choose a business in which you can create Contacts." } else { "Copy Contact is available only in an Account workflow." },
                ));
            }
        }
        if kind == "if-else" {
            for branch in step.get("branches").and_then(Value::as_array).cloned().unwrap_or_default() {
                for condition in conditions(branch.get("condition").unwrap_or(&Value::Null)) {
                    if names_steps_or_trigger(&condition.field) {
                        continue;
                    }
                    let field = strip_fields(&condition.field);
                    if keys.as_ref().is_some_and(|k| !k.contains(&field)) {
                        out.push(problem(Some(&id), None, format!("definition.steps.{id}.branches"), format!("The field {field} no longer exists; the branch cannot test it.")));
                    }
                }
            }
        }
        if kind == "wait"
            && let Some(waits) = step.get("conditions")
        {
            for condition in conditions(waits.get("filter").unwrap_or(&Value::Null)) {
                if names_steps_or_trigger(&condition.field) {
                    continue;
                }
                let field = strip_fields(&condition.field);
                if keys.as_ref().is_some_and(|k| !k.contains(&field)) {
                    out.push(problem(Some(&id), None, format!("definition.steps.{id}.conditions"), format!("The field {field} no longer exists; the wait cannot test it.")));
                }
            }
        }
        if kind == "goal"
            && let Some(tag) = step.get("condition").and_then(|c| c.get("tag")).and_then(Value::as_str)
            && let Some(sub) = &scope.sub_account_id
        {
            let tags = db
                .query("SELECT bool_or(deleted_at IS NULL) AS live FROM tags WHERE sub_account_id = $1 AND account_id = $2 AND lower(name) = lower($3)", &[Param::from(sub), Param::from(&scope.account_id), Param::from(tag)])
                .await?;
            if tags.first().and_then(|r| r.bool("live")) == Some(false) {
                out.push(problem(Some(&id), None, format!("definition.steps.{id}.condition.tag"), format!("The tag {tag} this goal waits for was deleted; choose another tag.")));
            }
        }
        if kind == "phone-menu" {
            let number_ids: Vec<String> = triggers_of(definition)
                .iter()
                .filter(|t| t.get("kind").and_then(Value::as_str) == Some("phone-menu.option"))
                .filter_map(|t| options_of(t).get("channelAccountId").and_then(Value::as_str).map(str::to_owned))
                .collect();
            if !number_ids.is_empty() {
                let option = step.get("transferTo").and_then(|t| t.get("option")).cloned().unwrap_or(Value::Null);
                if let CallResult::Ok { data, .. } = ctx.tools().call("ivr.options.check", json!({ "numberIds": number_ids, "option": option })).await? {
                    for p in data.get("problems").and_then(Value::as_array).cloned().unwrap_or_default() {
                        out.push(problem(Some(&id), None, format!("definition.steps.{id}.transferTo.option"), p.get("message").and_then(Value::as_str).unwrap_or("").to_owned()));
                    }
                }
            }
        }
        if kind != "tool" {
            continue;
        }
        let at = format!("definition.steps.{id}");
        let tool_name = step.get("tool").and_then(Value::as_str).unwrap_or("").to_owned();
        if let Some(closed) = closed_tool_reason(&tool_name) {
            out.push(problem(Some(&id), None, format!("{at}.tool"), closed));
            continue;
        }
        let tools = catalogue();
        let Some(tool) = tools.iter().find(|t| t.name == tool_name) else { continue };
        let input = step.get("input").and_then(Value::as_object).cloned().unwrap_or_default();
        out.extend(tool_input_problems(db, scope, &id, tool, &input).await?);
    }
    Ok(out)
}

struct RecordFind;

#[async_trait]
impl FindReference for RecordFind {
    async fn find(&self, db: &Db, place: &UndoPlace, id: &str) -> Result<bool, Error> {
        let Some(sub) = &place.sub_account_id else { return Ok(true) };
        if !UUID.is_match(id) {
            return Ok(false);
        }
        let found = find_records(db, &Place::new(sub.clone(), place.account_id.clone()), &[id.to_owned()], false).await?;
        Ok(found.get(id).is_some_and(|r| r.deleted_at.is_none()))
    }
}

fn lookup_of_named(names: &NamedBy) -> ReferenceLookup {
    match names {
        NamedBy::Staff => ReferenceLookup::Staff,
        NamedBy::Read(tool) => tool_lookup(tool),
        NamedBy::Record => ReferenceLookup::Find(Arc::new(RecordFind)),
    }
}

fn named_label(names: &NamedBy, field: &str) -> String {
    match names {
        NamedBy::Staff => "a User".to_owned(),
        NamedBy::Record => "a Record".to_owned(),
        NamedBy::Read(_) => format!("the {field}"),
    }
}

async fn tool_input_references(ctx: &Ctx, definition: &Value) -> Result<Vec<Value>, Error> {
    let mut refs: Vec<Held> = Vec::new();
    let named_already: HashSet<String> = references(definition).iter().map(reference_path).collect();
    let tools = catalogue();
    for step in steps_of(definition) {
        if step.get("disabled").is_some_and(madops_base::js::truthy) || step.get("kind").and_then(Value::as_str) != Some("tool") {
            continue;
        }
        let step_id = step.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
        let Some(tool) = tools.iter().find(|t| Some(t.name) == step.get("tool").and_then(Value::as_str)) else { continue };
        for named in named_ids(&tool.input, step.get("input").unwrap_or(&Value::Null)) {
            if !merge_fields(&Value::String(named.id.clone())).is_empty() {
                continue;
            }
            let joined: Vec<String> = named.path.iter().map(ToString::to_string).collect();
            let path = format!("definition.steps.{step_id}.input.{}", joined.join("."));
            if named_already.contains(&path) {
                continue;
            }
            let field = named
                .path
                .iter()
                .rev()
                .find_map(|p| match p {
                    PathPart::Key(k) => Some(k.clone()),
                    PathPart::Index(_) => None,
                })
                .unwrap_or_else(|| "id".to_owned());
            refs.push(Held { object: ObjectReference { path, id: named.id.clone(), label: named_label(&named.names, &field), lookup: lookup_of_named(&named.names) }, step_id: Some(step_id.clone()), trigger_id: None });
        }
    }
    if refs.is_empty() {
        return Ok(Vec::new());
    }
    Ok(unresolved_references(ctx, &refs).await?.into_iter().map(|u| problem(u.reference.step_id.as_deref(), None, u.reference.object.path.clone(), u.message)).collect())
}

async fn kind_problems(db: &Db, scope: &Scope, definition: &Value) -> Result<Vec<Value>, Error> {
    if scope.sub_account_id.is_none() {
        return Ok(Vec::new());
    }
    let mut out: Vec<Value> = Vec::new();
    for step in steps_of(definition) {
        if step.get("disabled").is_some_and(madops_base::js::truthy) {
            continue;
        }
        let id = step.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
        let mut named: Vec<(String, Value)> = Vec::new();
        if step.get("kind").and_then(Value::as_str) == Some("find-create") {
            named.push((format!("definition.steps.{id}.recordKind"), step.get("recordKind").cloned().unwrap_or(Value::Null)));
        }
        for field in ["target", "to"] {
            if let Some(Value::Object(at)) = step.get(field)
                && at.contains_key("linked")
            {
                named.push((format!("definition.steps.{id}.{field}.linked.kind"), at.get("linked").and_then(|l| l.get("kind")).cloned().unwrap_or(Value::Null)));
            }
        }
        for (path, kind) in named {
            let Value::String(kind) = kind else { continue };
            if kind.is_empty() {
                continue;
            }
            if kind_in(db, &place_of(scope), &kind).await?.is_none() {
                out.push(problem(Some(&id), None, path.clone(), format!("The Record kind {kind} named at {path} is not in this Sub-account, or was deleted; choose another.")));
            }
        }
    }
    Ok(out)
}

static RECORD_PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^record\.(fields\.)?").expect("record prefix"));
static CONTACT_PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^contact\.(fields\.)?").expect("contact prefix"));
static ENDS_SENTENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[.!?]$").expect("sentence end"));

async fn tool_input_problems(db: &Db, scope: &Scope, step_id: &str, tool: &Tool, input: &Map<String, Value>) -> Result<Vec<Value>, Error> {
    let fields = match scope.sub_account_id {
        None => Vec::new(),
        Some(_) => load_fields(db, &place_of(scope), Some("contact"), LoadFields::default()).await?,
    };
    let types: HashMap<String, String> = fields.iter().map(|f| (f.key.clone(), f.type_.clone())).collect();
    let types_by_name: HashMap<String, String> = fields.iter().map(|f| (merge_key(&f.key), f.type_.clone())).collect();
    let mut unknown_keys: HashSet<String> = HashSet::new();
    for (key, value) in input {
        if merge_fields(value).iter().any(|name| !name.starts_with("record.") && !name.starts_with("contact.")) {
            unknown_keys.insert(key.clone());
        }
    }
    let contact_type = |name: &str| -> Option<String> {
        if let Some(standard) = contact_merge_field(name) {
            return Some(if standard.key == "dateOfBirth" { "date".to_owned() } else { "text".to_owned() });
        }
        types_by_name.get(&merge_key(&CONTACT_PREFIX.replace(name, ""))).cloned()
    };
    let sample = |name: &str, _: Option<&MergeSpot>| -> Option<Value> {
        if name == "record.id" || name == "contact.id" {
            return Some(json!("0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b"));
        }
        let field = RECORD_PREFIX.replace(name, "").into_owned();
        let type_ = if name.starts_with("contact.") {
            contact_type(name)
        } else if name.starts_with("record.fields.") {
            types.get(&field).cloned()
        } else if field == "dateOfBirth" || field == "createdAt" {
            Some("date".to_owned())
        } else {
            Some("text".to_owned())
        };
        Some(match type_.as_deref() {
            Some("number" | "money") => json!(1),
            Some("date") => json!("2026-01-01"),
            _ => json!("text"),
        })
    };
    let rendered = render_deep(&Value::Object(input.clone()), &sample);
    let parsed = bounding_dates(|| tool.input.parse(&rendered));
    let Err(issues) = parsed else { return Ok(Vec::new()) };
    Ok(issues
        .iter()
        .filter(|issue| !unknown_keys.contains(&issue.path.first().map(ToString::to_string).unwrap_or_else(|| "undefined".to_owned())))
        .map(|issue| {
            let name: Vec<String> = issue.path.iter().map(ToString::to_string).collect();
            let name = name.join(".");
            let message = if ENDS_SENTENCE.is_match(&issue.message) { issue.message.clone() } else { format!("{}.", issue.message) };
            problem(Some(step_id), None, format!("definition.steps.{step_id}.input.{name}"), format!("The input {name} of {} does not fit what the step gives it: {message}", tool.name))
        })
        .collect())
}

const RECORD_PROPERTIES: [&str; 24] = [
    "id",
    "version",
    "firstName",
    "lastName",
    "email",
    "phone",
    "emails",
    "phones",
    "handles",
    "type",
    "city",
    "companyName",
    "dateOfBirth",
    "photoFileId",
    "address",
    "timeZone",
    "source",
    "dnd",
    "ownerId",
    "followerIds",
    "tags",
    "fields",
    "createdAt",
    "deletedAt",
];

static WORKFLOW_FILLS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(trigger|steps|enrollment)\.").expect("workflow fills"));
static LATER_KNOWN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(contact\.|record\.|custom_values\.)").expect("later known"));

fn workflow_fills(name: &str) -> bool {
    if WORKFLOW_FILLS.is_match(name) {
        return true;
    }
    name.strip_prefix("record.").is_some_and(|rest| RECORD_PROPERTIES.contains(&rest.split('.').next().unwrap_or("")))
}

fn disabled(step: &Value) -> bool {
    step.get("disabled").is_some_and(madops_base::js::truthy)
}

fn unique(list: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in list {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

pub async fn merge_field_warnings(ctx: &Ctx, scope: &Scope, definition: &Value) -> Result<Vec<Value>, Error> {
    let steps: Vec<(Value, Vec<String>)> = steps_of(definition).into_iter().filter(|s| !disabled(s)).map(|step| {
        let fields = unique(merge_fields(&step));
        (step, fields)
    }).collect();
    let all: Vec<String> = steps.iter().flat_map(|(_, f)| f.clone()).collect();
    if all.is_empty() {
        return Ok(Vec::new());
    }
    let mut open = unsigned_hook_warnings(definition, &steps);
    open.extend(website_fact_warnings(definition));
    let account = scope.sub_account_id.is_none();
    let also = |name: &str| workflow_fills(name) || (account && contact_merge_field(name).is_none() && LATER_KNOWN.is_match(name));
    let unknown: HashSet<String> = unknown_merge_fields(ctx, &all, None, Some(&also)).await?.into_iter().collect();
    let mut out: Vec<Value> = Vec::new();
    for (step, fields) in &steps {
        let id = step.get("id").and_then(Value::as_str).unwrap_or("");
        for f in fields.iter().filter(|f| unknown.contains(*f)) {
            out.push(problem(
                Some(id),
                None,
                format!("definition.steps.{id}"),
                format!("{{{{{f}}}}} in step {id} is not a merge field we know, so it will be empty (or its fallback) when the step runs. Check its spelling, or add the custom field first."),
            ));
        }
    }
    out.extend(open);
    Ok(out)
}

fn unsigned_hook_warnings(definition: &Value, steps: &[(Value, Vec<String>)]) -> Vec<Value> {
    let unsigned: Vec<Value> = triggers_of(definition).into_iter().filter(|t| t.get("kind").and_then(Value::as_str) == Some("inbound-webhook") && options_of(t).get("requireSignature") != Some(&Value::Bool(true))).collect();
    if unsigned.is_empty() {
        return Vec::new();
    }
    let ids: Vec<String> = unsigned.iter().map(|t| t.get("id").and_then(Value::as_str).unwrap_or("").to_owned()).collect();
    let which = if unsigned.len() == 1 { format!("the inbound webhook {}", ids[0]) } else { format!("the inbound webhooks {}", ids.join(", ")) };
    steps
        .iter()
        .filter(|(_, fields)| fields.iter().any(|f| f.starts_with("trigger.")))
        .map(|(step, fields)| {
            let id = step.get("id").and_then(Value::as_str).unwrap_or("");
            let named: Vec<String> = fields.iter().filter(|f| f.starts_with("trigger.")).map(|f| format!("{{{{{f}}}}}")).collect();
            problem(
                Some(id),
                None,
                format!("definition.steps.{id}"),
                format!(
                    "Step {id} takes {} from the request that starts the run, and {which} {} requests without a signature, so anyone with the address chooses what it acts on. Turn on \"require signature\" for the webhook, or use the enrolled Contact's own fields.",
                    named.join(", "),
                    if unsigned.len() == 1 { "takes" } else { "take" }
                ),
            )
        })
        .collect()
}

fn website_fact_warnings(definition: &Value) -> Vec<Value> {
    let kinds: Vec<String> = triggers_of(definition).iter().map(|t| t.get("kind").and_then(Value::as_str).unwrap_or("").to_owned()).collect();
    steps_of(definition)
        .into_iter()
        .filter(|s| !disabled(s))
        .filter_map(|step| {
            let get = |k: &str| step.get(k).cloned().unwrap_or(Value::Null);
            let parts = match step.get("kind").and_then(Value::as_str) {
                Some("send") => json!([get("address"), get("cc"), get("bcc")]),
                Some("tool") => json!([get("input")]),
                Some("webhook") => json!([get("url")]),
                _ => json!([]),
            };
            let named: Vec<String> = unique(merge_fields(&parts)).into_iter().filter(|name| untrusted_field(&kinds, name)).collect();
            if named.is_empty() {
                return None;
            }
            let id = step.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
            let shown: Vec<String> = named.iter().map(|f| format!("{{{{{f}}}}}")).collect();
            Some(problem(
                Some(&id),
                None,
                format!("definition.steps.{id}"),
                format!("Step {id} sends to or acts on {}, which a website visitor sent, so anyone can choose what it does. Use the enrolled Contact's own fields instead.", shown.join(", ")),
            ))
        })
        .collect()
}

const AGENT_READER: &str = "live-ai-agents.get";
const NUMBERS_READER: &str = "channel-accounts.list";

pub const READINESS_READS: [&str; 3] = [AGENT_READER, NUMBERS_READER, "settings.get"];

fn has_sms(list: Option<&Value>) -> Option<bool> {
    list.and_then(Value::as_array).map(|l| l.iter().any(|c| c.as_str() == Some("sms")))
}

fn needs_phone_number(step: &Value) -> bool {
    let channel = step.get("channel").and_then(Value::as_str);
    match step.get("kind").and_then(Value::as_str) {
        Some("call" | "ai-call" | "voicemail-drop") => true,
        Some("send" | "interactive") => matches!(channel, Some("sms" | "mms")),
        Some("review-request") => has_sms(step.get("channels")).unwrap_or(channel == Some("sms")),
        Some("invoice") => has_sms(step.get("channels")).unwrap_or(false),
        _ => false,
    }
}

pub async fn readiness_warnings(ctx: &Ctx, scope: &Scope, definition: &Value) -> Result<Vec<Value>, Error> {
    let steps: Vec<Value> = steps_of(definition).into_iter().filter(|s| !disabled(s)).collect();
    let at = |step: &Value, message: String| -> Value {
        let id = step.get("id").and_then(Value::as_str).unwrap_or("");
        problem(Some(id), None, format!("definition.steps.{id}"), message)
    };
    let mut out: Vec<Value> = Vec::new();
    for step in &steps {
        if step.get("kind").and_then(Value::as_str) != Some("book-appointment") || step.get("when").and_then(Value::as_str) != Some("given") {
            continue;
        }
        let Some(start) = step.get("start") else { continue };
        if !merge_fields(start).is_empty() {
            continue;
        }
        if let BookingStart::Problem(problem_text) = booking_start(start.as_str().unwrap_or("")) {
            let id = step.get("id").and_then(Value::as_str).unwrap_or("");
            out.push(at(step, format!("The time to book in step {id} {problem_text}, so the step will book nothing. Give {GIVEN_TIME_FORMS}.")));
        }
    }
    for trigger in triggers_of(definition) {
        if trigger.get("kind").and_then(Value::as_str) != Some("schedule") {
            continue;
        }
        let options = options_of(&trigger);
        let Some(day) = once_date(&options) else { continue };
        let zone = workflow_zone(definition, place_zone_of(ctx).await?.as_deref());
        if next_scheduled(&options, &zone, ctx.now()).is_some() {
            continue;
        }
        let time = match options.get("at") {
            Some(Value::String(at)) => format!(" at {at}"),
            _ => String::new(),
        };
        let id = trigger.get("id").and_then(Value::as_str).unwrap_or("");
        out.push(problem(None, Some(id), format!("definition.triggers.{id}.options.date"), format!("This schedule runs once on {day}{time} ({zone}), which has passed, so it starts no one. Choose a day still to come.")));
    }
    if scope.sub_account_id.is_none() {
        return Ok(out);
    }
    for step in &steps {
        if step.get("kind").and_then(Value::as_str) != Some("ai-call") {
            continue;
        }
        let read = ctx.tools().call(AGENT_READER, json!({ "id": step.get("agentId").cloned().unwrap_or(Value::Null) })).await?;
        let id = step.get("id").and_then(Value::as_str).unwrap_or("");
        match read {
            CallResult::Err(error) if error.code != ErrorCode::NotFound => continue,
            CallResult::Err(_) => out.push(at(step, format!("The Live AI agent step {id} calls with is not found, so the step will fail."))),
            CallResult::Ok { data, .. } => {
                if data.get("status").and_then(Value::as_str) != Some("live") {
                    let name = data.get("name").and_then(Value::as_str).unwrap_or("The Live AI agent");
                    out.push(at(step, format!("{name} is not live yet, so step {id} will fail until it is published.")));
                }
            }
        }
    }
    let phoning: Vec<&Value> = steps.iter().filter(|s| needs_phone_number(s)).collect();
    if !phoning.is_empty()
        && let CallResult::Ok { data, .. } = ctx.tools().call(NUMBERS_READER, json!({ "channel": "sms" })).await?
    {
        let numbers = data.get("channelAccounts").and_then(Value::as_array).map(|l| l.iter().filter(|a| a.get("status").and_then(Value::as_str) != Some("disconnected")).count()).unwrap_or(0);
        if numbers == 0 {
            for step in phoning {
                let id = step.get("id").and_then(Value::as_str).unwrap_or("");
                out.push(at(step, format!("This Sub-account has no phone number yet, so step {id} cannot call or text. Buy one in Settings › Phone numbers.")));
            }
        }
    }
    Ok(out)
}

pub async fn lacked_right(ctx: &Ctx, scope: &Scope, step: &Value, every: bool) -> Result<Option<(String, RoleAction)>, Error> {
    let kind = step.get("kind").and_then(Value::as_str).unwrap_or("");
    let mut needs: Vec<(String, RoleAction)> = step_rights(kind).unwrap_or_default().into_iter().filter_map(|r| RoleAction::parse(r.action).map(|a| (r.module.to_owned(), a))).collect();
    let tools = catalogue();
    let names: Vec<String> = if kind == "tool" {
        vec![step.get("tool").and_then(Value::as_str).unwrap_or("").to_owned()]
    } else if every {
        tools_of_step(step).into_iter().map(str::to_owned).collect()
    } else if kind == "approval" && step.get("about").and_then(Value::as_str) == Some("post") {
        vec![POST_APPROVAL_TOOL.to_owned()]
    } else {
        Vec::new()
    };
    for name in names {
        if let Some(tool) = tools.iter().find(|t| t.name == name) {
            needs.push((tool.permission.module.to_owned(), tool.permission.action));
        }
    }
    if every && kind == "find-create" && step.get("create").is_some() {
        needs.push((kind_spec(step.get("recordKind").and_then(Value::as_str).unwrap_or("")).module.clone(), RoleAction::Create));
    }
    if kind == "book-appointment"
        && let Some(status) = step.get("status").and_then(Value::as_str)
        && status.to_lowercase() != "booked"
    {
        needs.push(("calendars".to_owned(), RoleAction::Edit));
    }
    if kind == "opportunity" && step.get("action").and_then(Value::as_str) == Some("remove") {
        needs.push(("opportunities".to_owned(), RoleAction::Delete));
    }
    if kind == "send" && step.get("mediaFileIds").and_then(Value::as_array).is_some_and(|l| !l.is_empty()) {
        needs.push(("media".to_owned(), RoleAction::View));
    }
    if kind == "ai" && step.get("task").and_then(Value::as_str) == Some("agent") && step.get("agent").and_then(|a| a.get("liveAgentId")).is_some() {
        for r in step_rights("ai-call").unwrap_or_default() {
            if let Some(action) = RoleAction::parse(r.action) {
                needs.push((r.module.to_owned(), action));
            }
        }
    }
    for (module, action) in needs {
        if !may_do(ctx, scope, &module, action).await? {
            return Ok(Some((module, action)));
        }
    }
    Ok(None)
}

pub fn stopped_key(workflow_id: &str) -> String {
    format!("workflow-stopped:{workflow_id}")
}

pub fn no_owner_key(workflow_id: &str) -> String {
    format!("workflow-no-owner:{workflow_id}")
}

pub fn right_words(module: &str, action: RoleAction) -> String {
    right_in_words(module, action.as_str())
}

pub async fn require_step_rights(ctx: &Ctx, scope: &Scope, definition: &Value) -> Result<(), Error> {
    let mut missing: Vec<FieldProblem> = Vec::new();
    for step in steps_of(definition) {
        if disabled(&step) {
            continue;
        }
        if let Some((module, action)) = lacked_right(ctx, scope, &step, false).await? {
            let id = step.get("id").and_then(Value::as_str).unwrap_or("");
            missing.push(FieldProblem::new(format!("steps.{id}"), format!("Your Role does not allow you to {}, which step {id} needs.", right_words(&module, action))));
        }
    }
    if !missing.is_empty() {
        let message: Vec<String> = missing.iter().map(|m| m.message.clone()).collect();
        return Err(ToolError::new(ErrorCode::Forbidden, message.join(" ")).with_fields(missing).into());
    }
    Ok(())
}

pub async fn undated_once_warnings(ctx: &Ctx, definition: &Value) -> Result<Vec<Value>, Error> {
    let undated: Vec<Value> = triggers_of(definition)
        .into_iter()
        .filter(|t| t.get("kind").and_then(Value::as_str) == Some("schedule") && options_of(t).get("every").and_then(Value::as_str) == Some("once") && once_date(&options_of(t)).is_none())
        .collect();
    if undated.is_empty() {
        return Ok(Vec::new());
    }
    let zone = workflow_zone(definition, place_zone_of(ctx).await?.as_deref());
    let mut out: Vec<Value> = Vec::new();
    for trigger in undated {
        let options = options_of(&trigger);
        let Some(at) = next_scheduled(&options, &zone, ctx.now()) else { continue };
        let time = match options.get("at") {
            Some(Value::String(at)) => format!(" at {at}"),
            _ => String::new(),
        };
        let id = trigger.get("id").and_then(Value::as_str).unwrap_or("");
        out.push(problem(
            None,
            Some(id),
            format!("definition.triggers.{id}.options.date"),
            format!(
                "This schedule runs once and names no day, as it did when this version was published: it runs on {}{time} ({zone}). A new publish of it needs a day.",
                madops_base::shared::wall_clock::date_of(at, &zone).as_str()
            ),
        ));
    }
    Ok(out)
}
