// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use madops_base::context::{CallResult, Caller, CheckFor, CheckedFor, Ctx, OutsideAgain, OutsideOptions, OutsideWork};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::json::{string_of, text_of};
use madops_base::kit::{NamedBy, PathPart, named_ids};
use madops_base::record::access::{owners_and_admins, user_access, user_in_sub_account};
use madops_base::record::fields::{LoadFields, load_fields};
use madops_base::record::filter::{FilterEnv, FilterEnvOptions, Reader, check_operators, filter_env, operators_for};
use madops_base::record::kinds::{kind_in, kind_spec, standard_fields};
use madops_base::record::merge::{MergeSpot, meant_for};
use madops_base::record::merge_fields::{contact_merge_field, merge_key, unknown_merge_fields};
use madops_base::record::references::{FindReference, ObjectReference, ReferenceLookup, limited_to_others, unresolved_references};
use madops_base::record::Place;
use madops_base::record::state::{UndoPlace, find_records};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{RoleAction, Tool};
use madops_base::z::bounding_dates;
use madops_base::shared::opt_out::{ReplyMeaning, asks_for_opt_out, reply_meaning};
use madops_base::words::right_in_words;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::catalogue::{CONTACT_FIELDS, POST_APPROVAL_TOOL, PUBLISHED_OPTION_VALUES, TRIGGER_BY_KIND, all_given, fact_path_of, step_rights, tools_of_step, trigger_refs, trigger_spec, untrusted_field};
use crate::definition::{FlatCondition, REVIEW_LINK, Reference, adds_without_pause, bindings_for, clashing, conditions, fields_without_fallback, live_bindings, loose_steps, merge_fields, problem, references, render_deep, said_without_fallback, steps_of, words_of, tested_by, triggers_of, unknown_settings, unmade_wait_warnings, unreadable_code, with_template_fields};
use crate::inbound::Proof;
use crate::js::{js_lower_trim, strings};
use crate::program::ai_tool_of;
use crate::store::{Scope, db_of, parse_definition_value, readable};
use crate::timed::{next_scheduled, once_date, options_of, place_zone_of, workflow_zone};
use crate::tools::acting::{BookingStart, GIVEN_TIME_FORMS, booking_start};
use crate::tools::plans::statuses_here;
use crate::tools::common::{catalogue, closed_tool_reason, field_keys_of, may_do, place_of};
use crate::tools::misc::{UseOf, uses_in};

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
        list_of(data, list).iter().any(|g| list_of(g, "channels").iter().any(|c| c.get("id").and_then(Value::as_str) == Some(id) && text_of(c, "kind") == "private"))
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
            let part = course_part_trigger(text_of(trigger, "kind"))?;
            let options = options_of(trigger);
            let course_id = options.get("courseId").and_then(Value::as_str)?.to_owned();
            let part_id = options.get(if part == "module" { "moduleId" } else { "lessonId" }).and_then(Value::as_str)?.to_owned();
            (!course_id.is_empty() && !part_id.is_empty()).then(|| Named { trigger_id: text_of(trigger, "id").to_owned(), part, course_id, part_id })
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
    let name_of = |v: &Value| text_of(v, "name").to_owned();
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
        out.push(at_trigger(&n.trigger_id, if part == "module" { ".options.moduleId" } else { ".options.lessonId" }, message));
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
        ("social-post.failed", "channelAccountId") => tool_lookup(SOCIAL_ACCOUNT_READER),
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
            found: Some(Arc::new(|data: &Value, _: &str| text_of(data, "status") == "connected")),
            next: None,
        },
        ("review-request", "collectorId") => ReferenceLookup::Tool {
            tool: "testimonials.collectors.get".to_owned(),
            input: None,
            found: Some(Arc::new(|data: &Value, _: &str| text_of(data, "status") == "published")),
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

const LINK_LABEL_READER: &str = "records.link-labels.get";

pub const TRIGGER_OPTION_READS: [&str; 18] = [
    "calendars.statuses.list",
    LINK_LABEL_READER,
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
    "sites.webinars.get",
    "whatsapp-templates.list",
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

pub fn choice_lookup(kind: &str, trigger_id: Option<&str>, step_id: Option<&str>, path: &[Value], definition: &Value) -> Option<ReferenceLookup> {
    Some(match (kind, last_field(path).as_deref()) {
        ("template", Some("templateId" | "fallbackTemplateId")) if step_id.is_some() => listed("whatsapp-templates.list", "templates", has_id),
        ("other", Some("stageId")) => pipeline_stage(),
        ("other", Some("webinarId")) => ReferenceLookup::Tool {
            tool: "sites.webinars.get".to_owned(),
            input: Some(Arc::new(|id: &str| Map::from_iter([("webinarId".to_owned(), json!(id))]))),
            found: None,
            next: None,
        },
        _ => return lookup_of(kind, trigger_id, step_id, path, definition),
    })
}

const AD_ACCOUNT_READER: &str = "ad-accounts.get";
const SOCIAL_ACCOUNT_READER: &str = "social-accounts.get";
const CHANNEL_ACCOUNT_READER: &str = "channel-accounts.get";

fn not_connected(status: &str) -> Option<&'static str> {
    match status {
        "disconnected" => Some("is disconnected"),
        "needs-reconnect" => Some("needs reconnecting"),
        "revoked" => Some("had its access revoked by the provider"),
        _ => None,
    }
}

async fn disconnected_problems(ctx: &Ctx, definition: &Value, of_steps: bool) -> Result<Vec<Value>, Error> {
    let mut out: Vec<Value> = Vec::new();
    let mut read: HashMap<String, Option<(String, String)>> = HashMap::new();
    let off: HashSet<String> = steps_of(definition).iter().filter(|s| disabled(s)).filter_map(|s| string_of(s, "id")).collect();
    for r in references(definition) {
        if r.step_id.is_some() != of_steps || r.step_id.as_ref().is_some_and(|id| off.contains(id)) || !UUID.is_match(&r.value) {
            continue;
        }
        let tool = match lookup_of(&r.kind, r.trigger_id.as_deref(), r.step_id.as_deref(), &r.path, definition) {
            _ if r.kind == "channel-account" => CHANNEL_ACCOUNT_READER.to_owned(),
            Some(ReferenceLookup::Tool { tool, .. }) if [CHANNEL_ACCOUNT_READER, AD_ACCOUNT_READER, SOCIAL_ACCOUNT_READER].contains(&tool.as_str()) => tool,
            _ => continue,
        };
        let key = format!("{tool}\u{0}{}", r.value);
        if !read.contains_key(&key) {
            let account = ctx.tools().call(&tool, json!({ "id": r.value })).await?.data().and_then(|data| string_of(data, "name").zip(string_of(data, "status")));
            read.insert(key.clone(), account);
        }
        let Some(Some((name, status))) = read.get(&key) else { continue };
        let Some(state) = not_connected(status) else { continue };
        let then = match &r.step_id {
            Some(id) => format!("step {id} cannot use it"),
            None => "this trigger can start nothing".to_owned(),
        };
        out.push(problem(r.step_id.as_deref(), r.trigger_id.as_deref(), reference_path(&r), format!("{name} {state}, so {then}; reconnect {name}, then publish again.")));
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
    for step in &live_steps(definition) {
        if text_of(step, "kind") != "send" {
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

fn held(r: &Reference, lookup: ReferenceLookup) -> Held {
    let is_tool = matches!(lookup, ReferenceLookup::Tool { .. });
    let lookup = if !UUID.is_match(&r.value) && !is_tool { ReferenceLookup::Find(Arc::new(NeverFound)) } else { lookup };
    Held { object: ObjectReference { path: reference_path(r), id: r.value.clone(), label: r.label.clone(), lookup }, step_id: r.step_id.clone(), trigger_id: r.trigger_id.clone() }
}

async fn unresolved_problems(ctx: &Ctx, definition: &Value, standing: bool) -> Result<Vec<Value>, Error> {
    let live: HashSet<String> = live_steps(definition).iter().filter_map(|s| string_of(s, "id")).collect();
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
        refs.push(held(&r, lookup));
    }
    unresolved(ctx, &refs, standing).await
}

async fn unresolved(ctx: &Ctx, refs: &[Held], standing: bool) -> Result<Vec<Value>, Error> {
    let mut gone = unresolved_references(ctx, refs).await?;
    if standing && !gone.is_empty() {
        let limited = limited_to_others(ctx, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref()).await?;
        gone.retain(|u| !u.hidden && !limited.iter().any(|(_, id)| *id == u.reference.object.id));
    }
    Ok(gone.into_iter().map(|u| problem(u.reference.step_id.as_deref(), u.reference.trigger_id.as_deref(), u.reference.object.path.clone(), u.message)).collect())
}

pub async fn bindings_to_choose(ctx: &Ctx, definition: &Value) -> Result<Vec<Value>, Error> {
    let missing = unresolved_problems(ctx, definition, false).await?;
    let (numbers, _) = channel_account_problems(ctx, definition, "definition").await?;
    let mut paths = references(definition).into_iter().map(|r| reference_path(&r));
    let mut out = bindings_for(definition);
    out.retain(|b| paths.next().is_some_and(|path| missing.iter().any(|p| p["path"] == path)) || numbers.iter().any(|p| chooses_account(b, p)));
    Ok(out)
}

pub async fn open_bindings(ctx: &Ctx, definition: &Value, stored: &[Value]) -> Result<Vec<Value>, Error> {
    let mut out = live_bindings(definition, stored);
    if out.iter().all(|b| !b["value"].is_null()) {
        return Ok(out);
    }
    let open: HashSet<&str> = out.iter().filter(|b| b["value"].is_null()).filter_map(|b| b["key"].as_str()).collect();
    let mut refs: Vec<Held> = Vec::new();
    let mut asked: HashSet<String> = HashSet::new();
    for r in references(definition).iter().filter(|r| open.contains(r.key.as_str())) {
        if r.kind == "credential" {
            asked.insert(reference_path(r));
        } else if merge_fields(&json!(r.value)).is_empty() {
            match choice_lookup(&r.kind, r.trigger_id.as_deref(), r.step_id.as_deref(), &r.path, definition) {
                _ if r.kind == "channel-account" => refs.push(held(r, account_lookup(r, definition))),
                Some(lookup) => refs.push(held(r, lookup)),
                None if r.path == [json!("agentId")] => {}
                None => drop(asked.insert(reference_path(r))),
            }
        }
    }
    asked.extend(unresolved(ctx, &refs, true).await?.iter().filter_map(|p| string_of(p, "path")));
    out.retain(|b| !b["value"].is_null() || asked.contains(&binding_path(b)));
    Ok(out)
}

fn account_lookup(r: &Reference, definition: &Value) -> ReferenceLookup {
    let channel = match &r.step_id {
        Some(_) => steps_of(definition).iter().find(|s| string_of(s, "id") == r.step_id).and_then(|s| string_of(s, "channel")),
        None => triggers_of(definition).iter().find(|t| string_of(t, "id") == r.trigger_id).and_then(|t| string_of(&t["options"], "channel")),
    };
    let found = move |data: &Value, _: &str| channel.as_ref().is_none_or(|channel| fits(&text_of(data, "channel"), channel));
    ReferenceLookup::Tool { tool: CHANNEL_ACCOUNT_READER.to_owned(), input: None, found: Some(Arc::new(found)), next: None }
}

fn fits(is: &str, channel: &str) -> bool {
    is == channel || (channel == "mms" && is == "sms")
}

fn binding_path(binding: &Value) -> String {
    reference_path_of(binding["stepId"].as_str(), binding["triggerId"].as_str(), binding["path"].as_array().map_or(&[], Vec::as_slice))
}

pub fn asked_by(binding: &Value, problem: &Value) -> bool {
    problem["path"] == binding_path(binding).as_str() || (chooses_account(binding, problem) && problem["path"].as_str().is_some_and(|p| p.ends_with(".channelAccountId")))
}

pub fn chooses_account(binding: &Value, problem: &Value) -> bool {
    binding["kind"] == "channel-account" && binding["stepId"] == problem["stepId"] && binding["triggerId"] == problem["triggerId"]
}

const CHECKS_LIMIT: Duration = Duration::from_secs(20);

pub struct SavedProblem {
    pub index: usize,
    pub step_id: String,
    pub path: String,
    pub message: String,
}

fn saved_input(step: &Value) -> Option<(&str, &Value, &'static str)> {
    let held = |key: &str| step.get(key).unwrap_or(&Value::Null);
    match step.get("kind").and_then(Value::as_str) {
        Some("tool") => Some((held("tool").as_str().unwrap_or(""), held("input"), "input")),
        Some("ai") if held("task") == "agent" && madops_base::js::truthy(held("agent")) => Some((ai_tool_of(step), held("agent"), "agent")),
        _ => None,
    }
}

tokio::task_local! {
    static ANSWERED: Value;
}

type Ask<'a> = (usize, &'a Value, &'static str, &'a Value, &'static str);

fn asks_of<'a>(definition: &'a Value, before: Option<&Value>) -> Vec<Ask<'a>> {
    let tools = catalogue();
    let known = before.map(steps_of).unwrap_or_default();
    let mut asks = Vec::new();
    for (index, step) in definition["steps"].as_array().into_iter().flatten().enumerate().filter(|(_, step)| !disabled(step)) {
        let Some((tool, input, at)) = saved_input(step) else { continue };
        if known.iter().any(|old| old.get("id") == step.get("id") && saved_input(old) == Some((tool, input, at)) && !disabled(old)) {
            continue;
        }
        let Some(checker) = tools.iter().find(|t| t.name == tool).and_then(|t| t.checked_by) else { continue };
        asks.push((index, step, checker, input, at));
    }
    asks
}

pub fn has_checks(definition: &Value, before: &Value) -> bool {
    !asks_of(definition, Some(before)).is_empty()
}

async fn answers_to(ctx: &Ctx, asks: &[Ask<'_>]) -> Result<Value, Error> {
    let mut asking: Vec<(&'static str, Value)> = Vec::new();
    for (_, _, checker, input, _) in asks {
        if !asking.iter().any(|(other, same)| other == checker && same == *input) {
            asking.push((checker, (*input).clone()));
        }
    }
    if asking.is_empty() {
        return Ok(json!([]));
    }
    let work: OutsideWork = Box::new(move |tools| {
        Box::pin(async move {
            let mut spent: HashMap<&str, Duration> = HashMap::new();
            let mut answers = Vec::new();
            for (checker, input) in asking {
                let spent = spent.entry(checker).or_default();
                let problems = if *spent < CHECKS_LIMIT {
                    let started = Instant::now();
                    let problems = asked_of(&tools, checker, input.clone()).await?;
                    *spent += started.elapsed();
                    problems
                } else {
                    Value::Null
                };
                answers.push(json!([checker, input, problems]));
            }
            Ok(Value::Array(answers))
        })
    });
    ctx.services.outside(work, Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::Reads) })).await
}

pub async fn with_checks_answered<T>(ctx: &Ctx, definitions: &[(Value, Option<Value>)], work: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    if ANSWERED.try_with(|_| ()).is_ok() {
        return work.await;
    }
    let asks: Vec<Ask> = definitions.iter().flat_map(|(definition, before)| asks_of(definition, before.as_ref())).collect();
    let answers = answers_to(ctx, &asks).await?;
    ANSWERED.scope(answers, work).await
}

async fn asked_of(tools: &Caller, checker: &str, input: Value) -> Result<Value, Error> {
    let read = tools.call(checker, input).await?;
    Ok(read.data().map(|data| data["problems"].clone()).unwrap_or_default())
}

pub async fn saved_input_problems(ctx: &Ctx, definition: &Value, before: Option<&Value>) -> Result<Vec<SavedProblem>, Error> {
    let asks = asks_of(definition, before);
    let answers = ANSWERED.try_with(Value::clone).unwrap_or_default();
    let mut out = Vec::new();
    for (index, step, checker, input, at) in asks {
        let answered = answers.as_array().into_iter().flatten().find(|one| one[0] == checker && one[1] == *input);
        let problems = match answered {
            Some(one) => one[2].clone(),
            None => asked_of(&ctx.tools(), checker, input.clone()).await?,
        };
        for p in problems.as_array().into_iter().flatten() {
            out.push(SavedProblem {
                index,
                step_id: step["id"].as_str().unwrap_or("").to_owned(),
                path: format!("{at}.{}", p["path"].as_str().unwrap_or("")),
                message: p["message"].as_str().unwrap_or("").to_owned(),
            });
        }
    }
    Ok(out)
}

pub async fn channel_account_problems(ctx: &Ctx, definition: &Value, prefix: &str) -> Result<(Vec<Value>, Vec<Value>), Error> {
    struct One {
        path: String,
        id: String,
        channel: Option<String>,
        step_id: Option<String>,
        trigger_id: Option<String>,
        quiet: bool,
    }
    let mut named: Vec<One> = Vec::new();
    for (i, trigger) in triggers_of(definition).iter().enumerate() {
        let options = Value::Object(options_of(trigger));
        let other = trigger_refs(text_of(trigger, "kind")).iter().any(|r| r.option == "channelAccountId" && r.binding != "channel-account");
        if let Some(id) = string_of(&options, "channelAccountId") {
            named.push(One { path: format!("{prefix}.triggers.{i}.options.channelAccountId"), id, channel: string_of(&options, "channel"), step_id: None, trigger_id: string_of(trigger, "id"), quiet: other });
        }
    }
    for (i, step) in steps_of(definition).iter().enumerate() {
        if let Some(id) = string_of(step, "channelAccountId") {
            named.push(One { path: format!("{prefix}.steps.{i}.channelAccountId"), id, channel: string_of(step, "channel"), step_id: string_of(step, "id"), trigger_id: None, quiet: disabled(step) });
        }
    }
    for (channel, id) in definition["settings"]["senders"]["channelAccountIds"].as_object().into_iter().flatten() {
        named.push(One { path: format!("{prefix}.settings.senders.channelAccountIds.{channel}"), id: madops_base::z::value_string(id), channel: None, step_id: None, trigger_id: None, quiet: false });
    }
    let (mut unknown, mut mixed) = (Vec::new(), Vec::new());
    let mut read: HashMap<String, CallResult> = HashMap::new();
    for One { path, id, channel, step_id, trigger_id, quiet } in named {
        if !merge_fields(&json!(id)).is_empty() {
            continue;
        }
        let is_id = UUID.is_match(&id);
        if is_id && !read.contains_key(&id) {
            read.insert(id.clone(), ctx.tools().call(CHANNEL_ACCOUNT_READER, json!({ "id": id })).await?);
        }
        match read.get(&id) {
            Some(CallResult::Ok { data, .. }) => {
                let (is, name) = (madops_base::z::value_string(&data["channel"]), madops_base::z::value_string(&data["name"]));
                if let Some(channel) = channel.filter(|channel| !fits(&is, channel)) {
                    mixed.push(problem(step_id.as_deref(), trigger_id.as_deref(), &path, format!("{name} is a {is} Channel account, not {channel}; choose a {channel} account or the {is} Channel.")));
                }
            }
            Some(CallResult::Err(error)) if error.code != ErrorCode::NotFound => {}
            _ if quiet => {}
            _ => unknown.push(problem(step_id.as_deref(), trigger_id.as_deref(), &path, format!("The Channel account named at {path} is not in this Sub-account, or was deleted; choose another."))),
        }
    }
    Ok((unknown, mixed))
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
                        Some(row) => readable(parse_definition_value(&row.value("definition")))?.iter().flat_map(adds_without_pause).map(|a| a.workflow_id).collect(),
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
            out.push(at_step(&add.step_id, "", "This step adds Records to a workflow that adds them back to this one with no wait between, so they would loop without pause; put a wait before this step."));
        }
    }
    Ok(out)
}

const FORM_OPTIONS: [&str; 3] = ["formId", "surveyId", "quizId"];

fn form_of(options: &Map<String, Value>) -> Option<String> {
    FORM_OPTIONS.iter().filter_map(|o| options.get(*o)?.as_str()).find(|id| UUID.is_match(id)).map(str::to_owned)
}

async fn missing_questions(ctx: &Ctx, options: &Map<String, Value>, questions: &[String]) -> Result<Vec<String>, Error> {
    if questions.is_empty() {
        return Ok(Vec::new());
    }
    let Some(form_id) = form_of(options) else { return Ok(Vec::new()) };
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

async fn unheard_value_problems(ctx: &Ctx, scope: &Scope, definition: &Value) -> Result<Vec<Value>, Error> {
    let mut out: Vec<Value> = Vec::new();
    for trigger in &triggers_of(definition) {
        let kind = text_of(trigger, "kind");
        let id = text_of(trigger, "id");
        let options = options_of(trigger);
        for option in trigger_spec(kind).into_iter().flat_map(|spec| &spec.options) {
            let wanted: Vec<&str> = match options.get(option.name) {
                Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).collect(),
                Some(Value::String(one)) => vec![one],
                _ => continue,
            };
            let known: Vec<String> = match PUBLISHED_OPTION_VALUES.get(option.type_) {
                Some(values) => values.iter().map(|v| (*v).to_owned()).collect(),
                None if option.type_ == "appointment-status" && scope.sub_account_id.is_some() => match statuses_here(ctx).await {
                    Ok(known) => known,
                    Err(_) => continue,
                },
                None => continue,
            };
            let own_channel = |value: &str| option.type_ == "channel" && (value.starts_with("provider:") || (kind == "dnd.changed" && ["calls", "social"].contains(&value.to_lowercase().as_str())));
            for value in wanted.into_iter().map(str::trim).filter(|value| !value.is_empty() && !own_channel(value) && !known.iter().any(|k| k.to_lowercase() == value.to_lowercase())) {
                let instead = if option.type_ == "appointment-status" && value.to_lowercase() == "cancelled" { " For a cancelled appointment, use the trigger appointment.cancelled." } else { "" };
                out.push(at_trigger(id, &format!(".options.{}", option.name), format!("There is no {} \"{value}\" here, so this trigger would never start. Choose one of: {}.{instead}", option.name, known.join(", "))));
            }
        }
    }
    Ok(out)
}

async fn unfit_agent_problems(ctx: &Ctx, scope: &Scope, definition: &Value) -> Result<Vec<Value>, Error> {
    let mut out: Vec<Value> = Vec::new();
    if scope.sub_account_id.is_none() {
        return Ok(out);
    }
    for step in &live_steps(definition) {
        let (part, agent_id) = match (step.get("kind").and_then(Value::as_str), step.get("task").and_then(Value::as_str)) {
            (Some("ai-call"), _) => ("agentId", step.get("agentId")),
            (Some("tool"), _) if step["tool"] == "live-ai-agents.outbound.start" && step["input"]["channel"] == "call" => ("agentId", step["input"].get("id")),
            (Some("ai"), Some("agent")) => ("agent.liveAgentId", step.get("agent").and_then(|a| a.get("liveAgentId"))),
            _ => continue,
        };
        let Some(agent_id) = agent_id.and_then(Value::as_str) else { continue };
        let CallResult::Ok { data: agent, .. } = ctx.tools().call(AGENT_READER, json!({ "id": agent_id })).await? else { continue };
        let id = text_of(step, "id");
        let why = if part == "agentId" {
            let Some(why) = agent.get("noCallsWhy").and_then(Value::as_str) else { continue };
            out.push(at_step(id, &format!(".{part}"), format!("Step {id} would fail for everyone. {why}")));
            continue;
        } else {
            let CallResult::Ok { data: accounts, .. } = ctx.tools().call(NUMBERS_READER, json!({})).await? else { continue };
            let on = agent.get("channelAccountIds").and_then(Value::as_array).cloned().unwrap_or_default();
            let writes = |a: &Value| matches!(a.get("channel").and_then(Value::as_str), Some("sms" | "whatsapp" | "email")) && a.get("id").is_some_and(|id| on.contains(id));
            if accounts.get("channelAccounts").and_then(Value::as_array).is_some_and(|list| list.iter().any(writes)) {
                continue;
            }
            format!("is on no SMS, WhatsApp or email Channel, so it cannot write to the Contact and step {id} would fail each time. Put it on one first.")
        };
        let name = agent.get("name").and_then(Value::as_str).unwrap_or("The Live AI agent");
        out.push(at_step(id, &format!(".{part}"), format!("{name} {why}")));
    }
    Ok(out)
}

async fn backwards_link_problems(ctx: &Ctx, definition: &Value) -> Result<Vec<Value>, Error> {
    let mut out: Vec<Value> = Vec::new();
    for trigger in &triggers_of(definition) {
        let options = options_of(trigger);
        let text = |name: &str| options.get(name).and_then(Value::as_str).unwrap_or("");
        if !matches!(trigger.get("kind").and_then(Value::as_str), Some("record.linked" | "record.unlinked")) || !UUID.is_match(text("labelId")) {
            continue;
        }
        let CallResult::Ok { data: label, .. } = ctx.tools().call(LINK_LABEL_READER, json!({ "id": text("labelId") })).await? else { continue };
        let of = |name: &str| label.get(name).and_then(Value::as_str).unwrap_or("").to_owned();
        let (from, to) = (of("fromKind"), of("toKind"));
        if text("fromKind").to_lowercase() != from || text("toKind").to_lowercase() != to {
            let id = text_of(trigger, "id");
            out.push(at_trigger(id, ".options.fromKind", format!("The link \"{}\" goes from {from} to {to}, so this trigger would never start. Set fromKind to {from} and toKind to {to}, and check which side is enrolled.", of("name"))));
        }
    }
    Ok(out)
}

fn unreachable_path_problems(definition: &Value) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for step in live_steps(definition).iter().filter(|s| text_of(s, "kind") == "router") {
        let id = text_of(step, "id");
        let mut rest = false;
        for branch in step.get("branches").and_then(Value::as_array).into_iter().flatten() {
            let path = ["name", "id"].iter().find_map(|key| branch.get(*key).and_then(Value::as_str)).unwrap_or("");
            let why = match branch.get("values").and_then(Value::as_array) {
                Some(values) if values.is_empty() => "has no value, so nothing would ever take it. Give it a value, or delete it.",
                None if rest => "has no value, and another path already takes everything else, so nothing would ever take it. Give it a value, or delete it.",
                None => {
                    rest = true;
                    continue;
                }
                Some(_) => continue,
            };
            out.push(at_step(id, ".branches", format!("The path \"{path}\" of step {id} {why}")));
        }
    }
    out
}

pub async fn looked_up_problems(ctx: &Ctx, scope: &Scope, workflow_id: &str, definition: &Value, standing: bool) -> Result<Vec<Value>, Error> {
    let db = ctx.db()?;
    let mut out: Vec<Value> = Vec::new();
    out.extend(unresolved_problems(ctx, definition, standing).await?);
    out.extend(disconnected_problems(ctx, definition, false).await?);
    out.extend(course_module_problems(ctx, scope, definition).await?);
    out.extend(loops_through_others(db, scope, workflow_id, definition).await?);
    out.extend(tool_input_references(ctx, definition, standing).await?);
    out.extend(kind_problems(db, scope, definition).await?);
    out.extend(condition_problems(ctx, db, scope, definition).await?);
    out.extend(added_problems(db, scope, definition).await?);
    if scope.sub_account_id.is_some() {
        out.extend(channel_account_problems(ctx, definition, "definition").await?.0);
    }
    out.extend(unheard_value_problems(ctx, scope, definition).await?);
    out.extend(backwards_link_problems(ctx, definition).await?);
    out.extend(unreachable_path_problems(definition));
    out.extend(ungiven_facts(ctx, definition).await?.into_iter().filter(Ungiven::refused).map(|u| u.told()));
    out.extend(gone_from_triggers(ctx, db, scope, definition).await?);
    let theirs = fields_of_runs(db, scope, definition).await?;
    let mut tested: Vec<(String, bool, Vec<String>)> = Vec::new();
    for (kind, own) in run_kinds(definition) {
        let keys = field_keys_of(db, scope, &kind).await?.unwrap_or_default();
        tested.push((kind, own, keys));
    }
    let gone = |condition: &FlatCondition| {
        let read = |(kind, own, keys): &(String, bool, Vec<String>)| condition.field_on(kind, *own).is_some_and(|field| keys.iter().any(|key| key == field));
        scope.sub_account_id.is_some() && !names_steps_or_trigger(&condition.field) && !tested.iter().any(read)
    };
    for step in &live_steps(definition) {
        let id = text_of(step, "id");
        out.extend(unreadable_code(step).map(|why| at_step(id, ".source", why)));
        out.extend(copy_target_problem(ctx, scope, step).await?);
        for (part, condition) in tested_by(step).into_iter().filter(|(_, condition)| gone(condition)) {
            let what = if part == "branches" { "branch" } else { "wait" };
            out.push(at_step(id, &format!(".{part}"), format!("The field {} no longer exists; the {what} cannot test it.", strip_fields(&condition.field))));
        }
        for (path, field, of) in fields_named(step) {
            let known = match &of {
                Some(kind) => fields_of_kind(db, scope, kind).await?,
                None => theirs.clone(),
            };
            let Some(known) = known.filter(|known| !known.contains(&field) && !field.split_once('.').is_some_and(|(whole, _)| known.iter().any(|k| k == whole))) else { continue };
            let letters = |key: &str| key.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
            let meant = known.iter().find(|k| letters(k) == letters(&field)).map_or("choose another field for this step.".to_owned(), |k| format!("did you mean {k}?"));
            out.push(at_step(id, &format!(".{path}"), format!("There is no field {field}; {meant}")));
        }
        out.extend(goal_tag_problem(db, scope, step).await?);
        out.extend(phone_menu_problems(ctx, definition, step).await?);
        if text_of(step, "kind") != "tool" {
            continue;
        }
        let tool = text_of(step, "tool");
        if let Some(closed) = closed_tool_reason(tool) {
            out.push(at_step(id, ".tool", closed));
        } else if let Some(tool) = catalogue().iter().find(|t| t.name == tool) {
            let input = step.get("input").and_then(Value::as_object).cloned().unwrap_or_default();
            out.extend(tool_input_problems(db, scope, id, tool, &input).await?);
        }
    }
    Ok(out)
}

async fn gone_from_triggers(ctx: &Ctx, db: &Db, scope: &Scope, definition: &Value) -> Result<Vec<Value>, Error> {
    let mut out: Vec<Value> = Vec::new();
    for trigger in &triggers_of(definition) {
        let (id, kind) = (text_of(trigger, "id"), text_of(trigger, "kind"));
        let options = options_of(trigger);
        let mut named: Vec<String> = options.get("field").and_then(Value::as_str).filter(|_| matches!(kind, "record.field-changed" | "record.date")).map(str::to_owned).into_iter().collect();
        let mut questions: Vec<String> = Vec::new();
        for condition in conditions(&trigger["filter"]) {
            match fact_path_of(kind, &condition.field) {
                None => named.push(strip_fields(&condition.field)),
                Some(fact) => questions.extend(fact.strip_prefix("answers.").and_then(|rest| rest.split('.').next()).map(str::to_owned)),
            }
        }
        if let Some(keys) = field_keys_of(db, scope, &enrolled_kind(trigger)).await? {
            let gone = unique(named).into_iter().filter(|field| !keys.contains(field));
            out.extend(gone.map(|field| at_trigger(id, "", format!("The field {field} no longer exists; choose another field for this trigger."))));
        }
        out.extend(missing_questions(ctx, &options, &unique(questions)).await?.into_iter().map(|message| at_trigger(id, ".filter", message)));
    }
    Ok(out)
}

async fn copy_target_problem(ctx: &Ctx, scope: &Scope, step: &Value) -> Result<Option<Value>, Error> {
    if text_of(step, "kind") != "copy-contact" {
        return Ok(None);
    }
    let target = text_of(step, "toSubAccountId");
    let why = if scope.sub_account_id.is_some() {
        "Copy Contact is available only in an Account workflow."
    } else {
        let asked = CheckFor { tool: Some("contacts.create".to_owned()), sub_account_id: Some(Some(target.to_owned())), ..CheckFor::default() };
        if ctx.services.reaches(target).await? && matches!(ctx.services.check_for(asked).await?, CheckedFor::Allow(_)) {
            return Ok(None);
        }
        "Choose a business in which you can create Contacts."
    };
    Ok(Some(at_step(text_of(step, "id"), ".toSubAccountId", why)))
}

async fn goal_tag_problem(db: &Db, scope: &Scope, step: &Value) -> Result<Option<Value>, Error> {
    let (Some(sub), Some(tag), "goal") = (&scope.sub_account_id, step["condition"]["tag"].as_str(), text_of(step, "kind")) else { return Ok(None) };
    let tags = db
        .query("SELECT bool_or(deleted_at IS NULL) OR public.tag_called($1, $2, $3) IS NOT NULL AS live FROM tags WHERE sub_account_id = $1 AND account_id = $2 AND lower(name) = lower($3)", &[Param::from(sub), Param::from(&scope.account_id), Param::from(tag)])
        .await?;
    let deleted = tags.first().and_then(|r| r.bool("live")) == Some(false);
    Ok(deleted.then(|| at_step(text_of(step, "id"), ".condition.tag", format!("The tag {tag} this goal waits for was deleted; choose another tag."))))
}

async fn phone_menu_problems(ctx: &Ctx, definition: &Value, step: &Value) -> Result<Vec<Value>, Error> {
    let menus = triggers_of(definition).into_iter().filter(|t| text_of(step, "kind") == "phone-menu" && text_of(t, "kind") == "phone-menu.option");
    let number_ids: Vec<String> = menus.filter_map(|t| string_of(&t["options"], "channelAccountId")).collect();
    if number_ids.is_empty() {
        return Ok(Vec::new());
    }
    let CallResult::Ok { data, .. } = ctx.tools().call("ivr.options.check", json!({ "numberIds": number_ids, "option": step["transferTo"]["option"] })).await? else { return Ok(Vec::new()) };
    Ok(data["problems"].as_array().into_iter().flatten().map(|p| at_step(text_of(step, "id"), ".transferTo.option", text_of(p, "message"))).collect())
}

fn run_kinds(definition: &Value) -> Vec<(String, bool)> {
    let own: Vec<String> = triggers_of(definition).iter().map(enrolled_kind).collect();
    let about = |kind: &String| own.is_empty() || own.contains(kind);
    unique(["contact".to_owned()].into_iter().chain(own.iter().cloned()).collect()).into_iter().map(|kind| (kind.clone(), about(&kind))).collect()
}

fn run_kind(definition: &Value) -> Option<String> {
    let kinds: HashSet<String> = triggers_of(definition).iter().map(enrolled_kind).collect();
    if kinds.len() > 1 { None } else { Some(kinds.into_iter().next().unwrap_or_else(|| "contact".to_owned())) }
}

async fn condition_problems(ctx: &Ctx, db: &Db, scope: &Scope, definition: &Value) -> Result<Vec<Value>, Error> {
    if scope.sub_account_id.is_none() {
        return Ok(Vec::new());
    }
    let id_of = |v: &Value| text_of(v, "id").to_owned();
    let mut tested: Vec<(Vec<(String, bool)>, Option<String>, Option<String>, String, FlatCondition)> = Vec::new();
    for trigger in &triggers_of(definition) {
        let (id, kind) = (id_of(trigger), text_of(trigger, "kind"));
        let record = vec![(enrolled_kind(trigger), true)];
        let on_record = conditions(trigger.get("filter").unwrap_or(&Value::Null)).into_iter().filter(|c| fact_path_of(kind, &c.field).is_none());
        tested.extend(on_record.map(|c| (record.clone(), None, Some(id.clone()), format!("definition.triggers.{id}.filter"), c)));
    }
    let run = run_kinds(definition);
    for step in &live_steps(definition) {
        let id = id_of(step);
        let on_record = tested_by(step).into_iter().filter(|(_, c)| !names_steps_or_trigger(&c.field));
        tested.extend(on_record.map(|(part, c)| (run.clone(), Some(id.clone()), None, format!("definition.steps.{id}.{part}"), c)));
    }
    let mut envs: HashMap<String, Option<FilterEnv>> = HashMap::new();
    let mut out: Vec<Value> = Vec::new();
    for (kinds, step_id, trigger_id, path, condition) in tested {
        let mut judge = None;
        for (kind, own) in kinds {
            let Some(field) = condition.field_on(&kind, own) else { continue };
            if !envs.contains_key(&kind) {
                let env = match kind_in(db, &place_of(scope), &kind).await? {
                    Some(_) => Some(filter_env(db, &place_of(scope), &kind, Reader::Context(ctx), FilterEnvOptions::default()).await?),
                    None => None,
                };
                envs.insert(kind.clone(), env);
            }
            if envs.get(&kind).and_then(Option::as_ref).is_some_and(|env| operators_for(env, field, "field").is_ok()) {
                judge = Some((kind, field.to_owned()));
                break;
            }
        }
        let Some((env, field)) = judge.as_ref().and_then(|(kind, field)| Some((envs.get(kind)?.as_ref()?, field))) else { continue };
        let asked = json!({ "field": field, "op": condition.op, "value": condition.value });
        if let Err(error) = check_operators(env, Some(&asked), "condition") {
            out.push(problem(step_id.as_deref(), trigger_id.as_deref(), path, error.message));
        }
    }
    Ok(out)
}

async fn added_problems(db: &Db, scope: &Scope, definition: &Value) -> Result<Vec<Value>, Error> {
    let mut out: Vec<Value> = Vec::new();
    let run = run_kind(definition);
    for step in live_steps(definition).iter().filter(|s| text_of(s, "kind") == "update") {
        let linked = step.get("target").and_then(|t| t.get("linked"));
        let Some(kind) = linked.map_or(run.as_deref(), |l| l.get("kind").and_then(Value::as_str)) else { continue };
        let adds: Vec<&Value> = step.get("changes").and_then(Value::as_array).into_iter().flatten().filter(|c| text_of(c, "op") == "add").collect();
        if adds.is_empty() || scope.sub_account_id.is_none() || kind_in(db, &place_of(scope), kind).await?.is_none() {
            continue;
        }
        let defs = load_fields(db, &place_of(scope), Some(kind), LoadFields::default()).await?;
        let id = text_of(step, "id");
        for change in adds {
            let field = strip_fields(text_of(change, "field"));
            let def = defs.iter().find(|d| d.key == field);
            let counts = def.map_or(!standard_fields(kind).contains(&field) || kind_spec(kind).money_columns.contains(&field), |d| ["number", "money"].contains(&d.type_.as_str()));
            let by = change.get("value").unwrap_or(&Value::Null);
            let number = match (by, def) {
                (Value::String(text), Some(def)) => def.number_in(text).is_ok(),
                (Value::Object(money), _) => money.get("amountMicros").is_some_and(Value::is_number),
                (Value::Null, _) => false,
                _ => crate::js::number(Some(by)).is_finite(),
            };
            let why = if !counts {
                format!("{field} is not a number or money field, so nothing can be added to it.")
            } else if !number && merge_fields(by).is_empty() {
                format!("Say how much to add to {field}: a number, such as 1, or -1 to take one away.")
            } else {
                continue;
            };
            out.push(at_step(id, ".changes", why));
        }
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

async fn tool_input_references(ctx: &Ctx, definition: &Value, standing: bool) -> Result<Vec<Value>, Error> {
    let mut refs: Vec<Held> = Vec::new();
    let named_already: HashSet<String> = references(definition).iter().map(reference_path).collect();
    let tools = catalogue();
    for step in &live_steps(definition) {
        if text_of(step, "kind") != "tool" {
            continue;
        }
        let step_id = text_of(step, "id").to_owned();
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
    unresolved(ctx, &refs, standing).await
}

fn fields_named(step: &Value) -> Vec<(String, String, Option<String>)> {
    let mut out: Vec<(String, String, Option<String>)> = Vec::new();
    let mut add = |path: String, field: Option<&Value>, of: Option<&Value>| {
        if let Some(field) = field.and_then(Value::as_str).filter(|f| !f.is_empty() && merge_fields(&json!(f)).is_empty()) {
            out.push((path, strip_fields(field.strip_prefix("record.").unwrap_or(field)), of.and_then(Value::as_str).map(str::to_owned)));
        }
    };
    let each = |key: &str| step.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
    match text_of(step, "kind") {
        "update" => {
            let linked = step.get("target").and_then(|t| t.get("linked"));
            if linked.is_none() || linked.and_then(|l| l.get("kind")).is_some() {
                let of = linked.and_then(|l| l.get("kind"));
                each("changes").iter().enumerate().for_each(|(n, c)| add(format!("changes.{n}.field"), c.get("field"), of));
            }
            each("changes").iter().enumerate().filter(|(_, c)| text_of(c, "op") == "copy").for_each(|(n, c)| add(format!("changes.{n}.from"), c.get("from"), None));
        }
        "find-create" => add("by.field".to_owned(), step.get("by").and_then(|b| b.get("field")), step.get("recordKind")),
        "ai" | "formatter" => {
            if !["note", "files"].contains(&text_of(step, "writeTo")) {
                add("writeTo".to_owned(), step.get("writeTo"), None);
            }
            each("fields").iter().enumerate().for_each(|(n, f)| add(format!("fields.{n}.writeTo"), f.get("writeTo"), None));
        }
        "charge" => add("amount.field".to_owned(), step.get("amount").and_then(|a| a.get("field")), None),
        "wait" => add("until.field.name".to_owned(), step.get("until").and_then(|u| u.get("field")).and_then(|f| f.get("name")), None),
        _ => {}
    }
    out
}

async fn fields_of_kind(db: &Db, scope: &Scope, kind: &str) -> Result<Option<Vec<String>>, Error> {
    let own: &[&str] = if kind == "contact" { &CONTACT_FIELDS } else { &[] };
    let quiet = (kind == "contact").then_some("dnd");
    Ok(field_keys_of(db, scope, kind).await?.map(|keys| keys.into_iter().chain(own.iter().copied().chain(quiet).map(str::to_owned)).collect()))
}

async fn fields_of_runs(db: &Db, scope: &Scope, definition: &Value) -> Result<Option<Vec<String>>, Error> {
    if scope.sub_account_id.is_none() {
        return Ok(None);
    }
    let triggers = triggers_of(definition);
    let mut out: Vec<String> = Vec::new();
    if triggers.is_empty() {
        for kind in ["contact", "company", "opportunity"] {
            out.extend(fields_of_kind(db, scope, kind).await?.unwrap_or_default());
        }
        out.extend(load_fields(db, &place_of(scope), None, LoadFields::default()).await?.into_iter().map(|f| f.key));
    }
    for kind in unique(triggers.iter().map(enrolled_kind).chain(["contact".to_owned()]).collect()) {
        out.extend(fields_of_kind(db, scope, &kind).await?.unwrap_or_default());
    }
    Ok(Some(out))
}

async fn kind_problems(db: &Db, scope: &Scope, definition: &Value) -> Result<Vec<Value>, Error> {
    if scope.sub_account_id.is_none() {
        return Ok(Vec::new());
    }
    let mut out: Vec<Value> = Vec::new();
    for step in &live_steps(definition) {
        let id = text_of(step, "id");
        let mut named: Vec<(String, Value)> = Vec::new();
        if text_of(step, "kind") == "find-create" {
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
                out.push(problem(Some(id), None, path.clone(), format!("The Record kind {kind} named at {path} is not in this Sub-account, or was deleted; choose another.")));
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
            at_step(step_id, &format!(".input.{name}"), format!("The input {name} of {} does not fit what the step gives it: {message}", tool.name))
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

pub fn enrolled_kind(trigger: &Value) -> String {
    let kind = text_of(trigger, "kind");
    match options_of(trigger).get("kind") {
        Some(Value::String(named)) if !named.is_empty() => named.clone(),
        _ if kind.starts_with("opportunity.") => "opportunity".to_owned(),
        _ if kind.starts_with("ticket.") => "ticket".to_owned(),
        _ if kind == "task.due" => "task".to_owned(),
        _ => "contact".to_owned(),
    }
}

fn workflow_fills(name: &str) -> bool {
    if WORKFLOW_FILLS.is_match(name) {
        return true;
    }
    name.strip_prefix("record.").is_some_and(|rest| RECORD_PROPERTIES.contains(&rest.split('.').next().unwrap_or("")))
}

fn disabled(step: &Value) -> bool {
    step.get("disabled").is_some_and(madops_base::js::truthy)
}

fn live_steps(definition: &Value) -> Vec<Value> {
    steps_of(definition).into_iter().filter(|s| !disabled(s)).collect()
}

fn at_step(id: &str, part: &str, message: impl Into<String>) -> Value {
    problem(Some(id), None, format!("definition.steps.{id}{part}"), message)
}

fn at_trigger(id: &str, part: &str, message: impl Into<String>) -> Value {
    problem(None, Some(id), format!("definition.triggers.{id}{part}"), message)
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
    let mut definition = definition.clone();
    for step in definition.get_mut("steps").and_then(Value::as_array_mut).into_iter().flatten() {
        *step = with_template_fields(ctx, step, None, None).await?;
    }
    let definition = &definition;
    let steps: Vec<(Value, Vec<String>)> = live_steps(definition).into_iter().map(|step| {
        let fields = unique(merge_fields(&step));
        (step, fields)
    }).collect();
    let all: Vec<String> = steps.iter().flat_map(|(_, f)| f.clone()).collect();
    let mut open = unsigned_hook_warnings(definition, &steps);
    open.extend(website_fact_warnings(definition));
    open.extend(unknown_filter_warnings(definition));
    open.extend(step_output_warnings(definition, &steps));
    open.extend(ungiven_facts(ctx, definition).await?.iter().filter(|u| !u.refused()).map(Ungiven::told));
    if all.is_empty() {
        return Ok(open);
    }
    let account = scope.sub_account_id.is_none();
    let mut theirs: HashSet<String> = HashSet::new();
    let kinds = unique(triggers_of(definition).iter().map(enrolled_kind).filter(|kind| kind != "contact").collect());
    for kind in &kinds {
        theirs.extend(kind_spec(kind).readable.iter().map(|(name, _)| name.clone()));
        theirs.extend(field_keys_of(ctx.db()?, scope, kind).await?.unwrap_or_default());
    }
    let of_record = |name: &str| {
        let own = name.split_once('.').filter(|(of, _)| *of == "record" || kinds.iter().any(|kind| kind == of));
        own.is_some_and(|(_, rest)| ["id", "name"].contains(&rest) || theirs.contains(&strip_fields(rest)))
    };
    let also = |name: &str| workflow_fills(name) || of_record(name) || (account && contact_merge_field(name).is_none() && LATER_KNOWN.is_match(name));
    let unknown: HashSet<String> = unknown_merge_fields(ctx, &all, None, Some(&also)).await?.into_iter().collect();
    let mut out: Vec<Value> = Vec::new();
    for (step, fields) in &steps {
        let id = text_of(step, "id");
        let asks_for_review = text_of(step, "kind") == "review-request";
        for f in fields.iter().filter(|f| unknown.contains(*f) && !(asks_for_review && *f == REVIEW_LINK)) {
            let then = if meant_for(f) { "is not sent" } else { "goes without the sentence it is in" };
            out.push(at_step(id, "", format!("{{{{{f}}}}} in step {id} is not a merge field we know. Without a fallback, a message to a customer {then}. Check its spelling, or add the custom field first.")));
        }
        let (held, left_out): (Vec<String>, Vec<String>) = fields_without_fallback(step).into_iter().filter(|f| !unknown.contains(f)).partition(|f| meant_for(f));
        for (fields, then) in [(left_out, "the message goes without the sentence that needs it"), (held, "the message is not sent")] {
            if fields.is_empty() {
                continue;
            }
            let named = fields.iter().map(|f| format!("{{{{{f}}}}}")).collect::<Vec<_>>().join(", ");
            let (have, which) = if fields.len() == 1 { ("has", "it is blank") } else { ("have", "one is blank") };
            let mut note = at_step(id, "", format!("{named} in step {id} {have} no fallback. For a Contact where {which}, {then}."));
            note["note"] = json!(true);
            out.push(note);
        }
    }
    out.extend(open);
    Ok(out)
}

fn unsigned_hook_warnings(definition: &Value, steps: &[(Value, Vec<String>)]) -> Vec<Value> {
    let unsigned: Vec<Value> = triggers_of(definition).into_iter().filter(|t| text_of(t, "kind") == "inbound-webhook" && Proof::asked_by(t) == Proof::Unsigned).collect();
    if unsigned.is_empty() {
        return Vec::new();
    }
    let ids: Vec<String> = unsigned.iter().map(|t| text_of(t, "id").to_owned()).collect();
    let which = if unsigned.len() == 1 { format!("the inbound webhook {}", ids[0]) } else { format!("the inbound webhooks {}", ids.join(", ")) };
    steps
        .iter()
        .filter(|(_, fields)| fields.iter().any(|f| f.starts_with("trigger.")))
        .map(|(step, fields)| {
            let id = text_of(step, "id");
            let named: Vec<String> = fields.iter().filter(|f| f.starts_with("trigger.")).map(|f| format!("{{{{{f}}}}}")).collect();
            at_step(id, "", format!("Step {id} takes {} from the request that starts the run, and {which} {} requests from anyone, so whoever has the address chooses what it acts on. Ask for a secret header or a signature on the webhook, or use the enrolled Contact's own fields.", named.join(", "), if unsigned.len() == 1 { "takes" } else { "take" }),
            )
        })
        .collect()
}

fn kept_names(step: &Value) -> Option<Vec<String>> {
    let text = |key: &str| step.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
    let list: &[&str] = match step.get("kind").and_then(Value::as_str)? {
        "ai" => &["answer", "file", "toolCalls", "skills", "reason", "cost"],
        "webhook" | "app-action" => &["status", "body"],
        "interactive" => &["choice", "comment"],
        "find-opportunity" => &["id", "name", "pipelineId", "stageId", "status"],
        "loop" => &["item", "index"],
        "formatter" => return Some(vec![text("output")]),
        _ => return None,
    };
    let own = step.get("fields").and_then(Value::as_array).into_iter().flatten().filter_map(|f| f.get("name").and_then(Value::as_str));
    Some(if text("task") == "extract" { own.chain(list.iter().copied()).map(str::to_owned).collect() } else { list.iter().map(|n| (*n).to_owned()).collect() })
}

fn tested_fields(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(field)) = map.get("field")
                && map.contains_key("op")
            {
                out.push(field.clone());
            }
            map.values().for_each(|v| tested_fields(v, out));
        }
        Value::Array(items) => items.iter().for_each(|v| tested_fields(v, out)),
        _ => {}
    }
}

fn step_output_warnings(definition: &Value, steps: &[(Value, Vec<String>)]) -> Vec<Value> {
    let all = steps_of(definition);
    let mut out: Vec<Value> = Vec::new();
    for (step, fields) in steps {
        let id = text_of(step, "id");
        let mut named = fields.clone();
        tested_fields(step, &mut named);
        for field in unique(named) {
            let mut parts = field.split('.');
            let (Some("steps"), Some(from)) = (parts.next(), parts.next()) else { continue };
            let name = parts.next();
            let why = match all.iter().find(|s| text_of(s, "id") == from) {
                None => format!("this workflow has no step {from}"),
                Some(earlier) => match (kept_names(earlier), name) {
                    (Some(kept), Some(name)) if !kept.iter().any(|k| k == name) => format!("step {from} keeps no {name}, only {}", kept.join(", ")),
                    _ => continue,
                },
            };
            out.push(at_step(id, "", format!("Step {id} uses {{{{{field}}}}}, but {why}, so it will be empty when the step runs.")));
        }
    }
    out
}

struct Ungiven {
    step: String,
    field: String,
    why: String,
    decides: bool,
    said: bool,
    certain: bool,
}

impl Ungiven {
    fn refused(&self) -> bool {
        self.certain && self.decides
    }

    fn told(&self) -> Value {
        let Ungiven { step, field, why, .. } = self;
        let then = if self.refused() {
            "so it can never go the right way. Choose a value the trigger gives."
        } else if !self.said {
            "so it will be empty when the step runs."
        } else if meant_for(field) {
            "so the message will not go out. Choose a value the trigger gives, or add a fallback."
        } else {
            "so the message goes out without the sentence that says it, and not at all if nothing else is left. Choose a value the trigger gives, or add a fallback."
        };
        let does = if self.refused() { "decides on" } else { "uses" };
        at_step(step, "", format!("Step {step} {does} {{{{{field}}}}}, but {why}, {then}"))
    }
}

fn needs(filter: &Value) -> HashSet<String> {
    if let Some(all) = filter.get("all").and_then(Value::as_array) {
        return all.iter().flat_map(needs).collect();
    }
    if let Some(any) = filter.get("any").and_then(Value::as_array) {
        return any.iter().map(needs).reduce(|a, b| a.intersection(&b).cloned().collect()).unwrap_or_default();
    }
    let blank = filter.get("value").is_none_or(|v| v.is_null() || v.as_str().is_some_and(|v| v.trim().is_empty()) || v.as_array().is_some_and(Vec::is_empty));
    let met_by_nothing = match filter.get("op").and_then(Value::as_str) {
        Some("empty" | "is_not") => true,
        Some("not_empty") => false,
        _ => blank,
    };
    filter.get("field").and_then(Value::as_str).filter(|_| !met_by_nothing).map(str::to_owned).into_iter().collect()
}

async fn ungiven_facts(ctx: &Ctx, definition: &Value) -> Result<Vec<Ungiven>, Error> {
    let triggers = triggers_of(definition);
    let kind = |t: &Value| text_of(t, "kind").to_owned();
    let mut used: Vec<Ungiven> = Vec::new();
    for step in &live_steps(definition) {
        let router = step.get("value").filter(|_| text_of(step, "kind") == "router");
        let mut decided = router.map(merge_fields).unwrap_or_default();
        let filters = step.get("branches").and_then(Value::as_array).into_iter().flatten().filter_map(|b| b.get("condition")).chain(step.get("conditions").and_then(|w| w.get("filter")));
        decided.extend(filters.flat_map(needs));
        let mut named = merge_fields(step);
        tested_fields(step, &mut named);
        let blank = said_without_fallback(step);
        for field in unique(named).into_iter().filter(|f| f.starts_with("trigger.")) {
            used.push(Ungiven { step: text_of(step, "id").to_owned(), decides: decided.contains(&field), said: blank.contains(&field), field, why: String::new(), certain: false });
        }
    }
    if used.is_empty() || triggers.is_empty() {
        return Ok(Vec::new());
    }
    let mut out: Vec<Ungiven> = Vec::new();
    let facts: HashSet<&str> = TRIGGER_BY_KIND.values().flat_map(|spec| spec.facts.iter().map(|f| f.name.split('.').next().unwrap_or(""))).collect();
    let given: Vec<Option<Vec<String>>> = triggers.iter().map(|t| all_given(&kind(t), &options_of(t))).collect();
    let open = triggers.iter().zip(&given).any(|(t, given)| given.is_none() && (trigger_spec(&kind(t)).is_none_or(|spec| spec.facts.is_empty()) || ["inbound-webhook", "app.event"].contains(&kind(t).as_str())));
    let mut asked: Option<(Vec<String>, Vec<String>)> = Some((Vec::new(), Vec::new()));
    if used.iter().any(|u| u.field.starts_with("trigger.answers.")) {
        for trigger in triggers.iter().filter(|t| trigger_spec(&kind(t)).is_some_and(|spec| spec.facts.iter().any(|f| f.name == "answers"))) {
            let read = match form_of(&options_of(trigger)) {
                Some(id) => ctx.tools().call(FORM_READER, json!({ "id": id })).await?,
                None => {
                    asked = None;
                    break;
                }
            };
            let (CallResult::Ok { data, .. }, Some((names, questions))) = (read, &mut asked) else {
                asked = None;
                break;
            };
            names.push(data.get("name").and_then(Value::as_str).unwrap_or("the form").to_owned());
            questions.extend(data.get("fields").and_then(Value::as_array).into_iter().flatten().filter_map(|f| f.get("key").and_then(Value::as_str)).map(str::to_owned));
        }
    }
    let kept: Vec<&String> = triggers.iter().zip(&given).filter(|(t, _)| kind(t) == "inbound-webhook").flat_map(|(_, given)| given.iter().flatten()).collect();
    let unkept = triggers.iter().any(|t| kind(t) == "inbound-webhook" && crate::js::strings(options_of(t).get("keep")).is_empty());
    let has_answers = |t: &Value| trigger_spec(&kind(t)).is_some_and(|spec| spec.facts.iter().any(|f| f.name == "answers"));
    let answers_certain = triggers.iter().zip(&given).all(|(t, given)| given.is_some() || has_answers(t));
    for one in used {
        let path = one.field.strip_prefix("trigger.").unwrap_or("").to_owned();
        let mut parts = path.split('.');
        let fact = parts.next().unwrap_or("");
        let within = |name: &String| *name == path || path.starts_with(&format!("{name}.")) || name.starts_with(&format!("{path}."));
        if kept.iter().any(|name| within(name)) {
            continue;
        }
        let (why, certain) = match (fact, parts.next(), &asked) {
            ("answers", Some(question), Some((names, questions))) if !open && !questions.iter().any(|q| q == question) => {
                (if names.is_empty() { "nothing that starts this workflow has answers".to_owned() } else { format!("{} has no question {question}, only {}", names.join(" or "), unique(questions.clone()).join(", ")) }, answers_certain)
            }
            ("answers", ..) if !given.iter().all(Option::is_some) => continue,
            _ if given.iter().all(|given| given.as_ref().is_some_and(|names| !names.iter().any(within))) => {
                let names = unique(given.iter().flatten().flatten().filter(|name| !["eventId", "actor", "hook"].contains(&name.as_str())).cloned().collect());
                (format!("nothing that starts this workflow gives {path}, only {}{}", names.join(", "), if kept.is_empty() { "" } else { " (a webhook gives what its keep names)" }), !unkept)
            }
            _ if !open && !facts.contains(fact) => (format!("no trigger gives {fact}"), false),
            _ => continue,
        };
        out.push(Ungiven { why, certain, ..one });
    }
    Ok(out)
}

fn unknown_filter_warnings(definition: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    for trigger in &triggers_of(definition) {
        let (kind, id) = (text_of(trigger, "kind"), text_of(trigger, "id"));
        let Some(known) = all_given(kind, &options_of(trigger)).filter(|_| kind != "inbound-webhook") else { continue };
        for c in conditions(&trigger["filter"]) {
            let Some(fact) = c.field.strip_prefix("trigger.") else { continue };
            let head = fact.split('.').next().unwrap_or("");
            if !known.iter().any(|name| name.split('.').next() == Some(head)) {
                let facts = unique(known.iter().map(|name| format!("trigger.{name}")).collect());
                out.push(at_trigger(id, ".filter", format!("The filter of trigger {id} tests {}, which {kind} does not give, so this condition is not judged as you expect. It gives {}.", c.field, facts.join(", "))));
            }
        }
    }
    out
}

fn website_fact_warnings(definition: &Value) -> Vec<Value> {
    let kinds: Vec<String> = triggers_of(definition).iter().map(|t| text_of(t, "kind").to_owned()).collect();
    let for_agents = kinds.iter().any(|kind| kind == crate::agent_tool::TRIGGER);
    live_steps(definition)
        .into_iter()
        .filter_map(|step| {
            let get = |k: &str| step.get(k).cloned().unwrap_or(Value::Null);
            let parts = match step.get("kind").and_then(Value::as_str) {
                Some("send") => json!([get("address"), get("cc"), get("bcc")]),
                Some("tool") => json!([get("input")]),
                Some("tags") if for_agents => json!([get("tags")]),
                Some("webhook") if for_agents => json!([get("url").as_str().map(|url| url.split('/').take(3).collect::<Vec<_>>().join("/"))]),
                Some("webhook") => json!([get("url")]),
                _ => json!([]),
            };
            let named: Vec<String> = unique(merge_fields(&parts)).into_iter().filter(|name| untrusted_field(&kinds, name)).collect();
            if named.is_empty() {
                return None;
            }
            let id = text_of(&step, "id");
            let shown: Vec<String> = named.iter().map(|f| format!("{{{{{f}}}}}")).collect();
            Some(at_step(id, "", format!("Step {id} sends to or acts on {}, which {} sent, so anyone can choose what it does. Use the enrolled Contact's own fields instead.", shown.join(", "), if for_agents { "whoever talks to the agent" } else { "a website visitor" })))
        })
        .collect()
}

const AGENT_READER: &str = "live-ai-agents.get";
const NUMBERS_READER: &str = "channel-accounts.list";
const CALLING_NUMBERS_READER: &str = "phone-numbers.list";
const USERS_READER: &str = "users.list";
const AGENTS_READER: &str = "live-ai-agents.list";
const REVIEW_SETTINGS_READER: &str = "review-requests.settings.get";

const SENDERS_READER: &str = "email-domains.list";
const INVOICES_READER: &str = "payments.invoices.list";
const INVOICES_LOOKED_AT: usize = 20;

pub const READINESS_READS: [&str; 9] = [AGENT_READER, AGENTS_READER, NUMBERS_READER, CALLING_NUMBERS_READER, SENDERS_READER, INVOICES_READER, USERS_READER, REVIEW_SETTINGS_READER, "settings.get"];

async fn from_address_problems(ctx: &Ctx, definition: &Value, steps: &[Value]) -> Result<Vec<Value>, Error> {
    let text = |v: Option<&Value>| v.and_then(Value::as_str).map(|v| v.trim().to_lowercase()).filter(|v| !v.is_empty() && merge_fields(&json!(v)).is_empty());
    let usual = text(definition.get("settings").and_then(|s| s.get("senders")).and_then(|s| s.get("email")));
    let emailing = steps.iter().filter(|s| text_of(s, "kind") == "send" && text_of(s, "channel") == "email");
    let named: Vec<(&Value, String)> = emailing.filter_map(|s| Some((s, text(s.get("from")).or_else(|| usual.clone())?))).collect();
    if named.is_empty() {
        return Ok(Vec::new());
    }
    let CallResult::Ok { data, .. } = ctx.tools().call(SENDERS_READER, json!({})).await? else { return Ok(Vec::new()) };
    let domains = data.get("domains").and_then(Value::as_array).cloned().unwrap_or_default();
    let senders: Vec<(String, bool)> = domains
        .iter()
        .filter(|d| d.get("deletedAt").is_none_or(Value::is_null))
        .flat_map(|d| d.get("senders").and_then(Value::as_array).into_iter().flatten().filter_map(|s| Some((s.get("address")?.as_str()?.to_lowercase(), d.get("canSend") == Some(&Value::Bool(true))))))
        .collect();
    let ready: Vec<&str> = senders.iter().filter(|(_, ready)| *ready).map(|(address, _)| address.as_str()).collect();
    let instead = if ready.is_empty() { "Leave From empty to send from the usual address.".to_owned() } else { format!("Choose {}, or leave From empty.", ready.join(" or ")) };
    let refused = named.into_iter().filter_map(|(step, from)| {
        let why = match senders.iter().find(|(address, _)| *address == from) {
            Some((_, true)) => return None,
            Some(_) => "its domain is not verified yet",
            None => "it is not one of this Sub-account's sending addresses",
        };
        let id = text_of(step, "id");
        Some(at_step(id, ".from", format!("Step {id} cannot send from {from}: {why}. {instead}")))
    });
    Ok(refused.collect())
}

fn every_invoice_warnings(definition: &Value, steps: &[Value]) -> Vec<Value> {
    let sets = |s: &&Value| match s.get("kind").and_then(Value::as_str) {
        Some("tags" | "update" | "opportunity" | "find-create") => true,
        Some("tool") => s.get("tool").and_then(Value::as_str).is_some_and(|tool| ["contacts.", "records.", "opportunities."].iter().any(|module| tool.starts_with(module))),
        _ => false,
    };
    let Some(first) = steps.iter().find(sets) else { return Vec::new() };
    if steps.iter().any(|s| !tested_by(s).is_empty() || text_of(s, "kind") == "router") {
        return Vec::new();
    }
    let step = text_of(first, "id");
    let unfiltered = |t: &Value| text_of(t, "kind") == "invoice.paid" && conditions(t.get("filter").unwrap_or(&Value::Null)).is_empty() && !options_of(t).get("productId").is_some_and(madops_base::js::truthy);
    let warn = |t: &Value| {
        let id = text_of(t, "id");
        at_trigger(id, ".options.productId", format!("This runs on every paid invoice, whatever it was for, and step {step} makes its change each time. If it is meant for one kind of sale, choose its product on the trigger."))
    };
    triggers_of(definition).iter().filter(|t| unfiltered(t)).map(warn).collect()
}

async fn free_line_warnings(ctx: &Ctx, definition: &Value, steps: &[Value]) -> Result<Vec<Value>, Error> {
    let waits: Vec<Value> = triggers_of(definition)
        .into_iter()
        .filter(|t| matches!(t.get("kind").and_then(Value::as_str), Some("invoice.paid" | "invoice.changed")) && options_of(t).get("productId").is_some_and(madops_base::js::truthy))
        .collect();
    if waits.is_empty() {
        return Ok(Vec::new());
    }
    let CallResult::Ok { data, .. } = ctx.tools().call(INVOICES_READER, json!({ "limit": INVOICES_LOOKED_AT })).await? else { return Ok(Vec::new()) };
    let invoices = data.get("invoices").and_then(Value::as_array).cloned().unwrap_or_default();
    let free = |line: &&Value| line.get("productId").is_none_or(Value::is_null) && text_of(line, "kind") != "late-fee";
    let lines = |i: &Value| i.get("lines").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut examples: Vec<String> = invoices
        .iter()
        .filter_map(|i| lines(i).iter().find(free).map(|line| format!("\"{}\" on {}", text_of(line, "description"), text_of(i, "number"))))
        .collect();
    examples.extend(steps.iter().filter(|s| text_of(s, "kind") == "invoice").filter_map(|s| {
        let items = s.get("items").and_then(Value::as_array)?;
        items.iter().find(free).map(|item| format!("\"{}\" in step {}", text_of(item, "name"), text_of(s, "id")))
    }));
    if examples.is_empty() {
        return Ok(Vec::new());
    }
    examples.truncate(3);
    let message = format!("This trigger waits for a product, and invoice lines typed by hand have none, so they never start it: {}. Choose the product on the line, or take the product off this trigger.", examples.join(", "));
    Ok(waits.iter().map(|t| problem(None, t.get("id").and_then(Value::as_str), format!("definition.triggers.{}.options.productId", text_of(t, "id")), message.clone())).collect())
}

fn opt_out_asked(step: &Value) -> Option<String> {
    let tool = text_of(step, "kind") == "tool";
    let said = if tool { step.get("input").filter(|_| step["tool"] == "conversations.send")? } else { step };
    if !tool && !matches!(step.get("kind").and_then(Value::as_str), Some("send" | "interactive")) {
        return None;
    }
    let texts = matches!(said.get("channel").and_then(Value::as_str), Some("sms" | "mms"));
    let opts_out = |word: &String| matches!(reply_meaning(word, texts), ReplyMeaning::OptOut { .. });
    strings(said.get("choices")).into_iter().chain(said.get("body").and_then(Value::as_str).and_then(asks_for_opt_out)).find(opts_out)
}

static BLANK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\[\p{L}[^\[\]{}<>"\n]{1,80}\]"#).expect("blank pattern"));

fn blanks_in(value: &Value) -> Vec<String> {
    match value {
        Value::String(s) => BLANK
            .find_iter(s)
            .filter(|m| !s[m.end()..].starts_with('(') && !s[..m.start()].ends_with(|c: char| c == '!' || c.is_alphanumeric()) && !s[..m.start()].ends_with("<!--"))
            .map(|m| m.as_str().to_owned())
            .collect(),
        Value::Array(items) => items.iter().flat_map(blanks_in).collect(),
        Value::Object(map) => map.values().flat_map(blanks_in).collect(),
        _ => Vec::new(),
    }
}

fn blank_problems(definition: &Value, live: Option<&Value>, say: impl Fn(&str, &str) -> String) -> Vec<Value> {
    let known = live.map(blanks_in).unwrap_or_default();
    let steps = live_steps(definition).into_iter().filter(|s| !matches!(s.get("kind").and_then(Value::as_str), Some("code" | "webhook")));
    steps
        .filter_map(|step| {
            let open: Vec<String> = unique(words_of(&step).iter().flat_map(blanks_in).collect()).into_iter().filter(|blank| !known.contains(blank)).collect();
            let id = text_of(&step, "id");
            (!open.is_empty()).then(|| at_step(id, "", say(id, &open.join(", "))))
        })
        .collect()
}

fn blank_warnings(definition: &Value) -> Vec<Value> {
    blank_problems(definition, None, |id, blanks| format!("Step {id} still has a blank to fill in: {blanks}. People will read it as it stands."))
}

pub fn left_blank_problems(ctx: &Ctx, definition: &Value, live: Option<&Value>) -> Vec<Value> {
    if !matches!(ctx.tenant.principal.kind, PrincipalKind::InAppAssistant | PrincipalKind::ConnectedAssistant | PrincipalKind::Routine | PrincipalKind::LiveAiAgent | PrincipalKind::WorkflowAiStep) {
        return Vec::new();
    }
    blank_problems(definition, live, |id, blanks| {
        format!("Step {id} still has a blank to fill in: {blanks}. Ask the User for the words; {{{{business.name}}}} and {{{{business.phone}}}} give the business's own name and phone. To send it as it stands, the User publishes it on the workflow's page.")
    })
}

fn has_sms(list: Option<&Value>) -> Option<bool> {
    list.and_then(Value::as_array).map(|l| l.iter().any(|c| c.as_str() == Some("sms")))
}

fn only_channel(step: &Value) -> Option<&str> {
    let channel = step.get("channel").and_then(Value::as_str);
    let channel = match step.get("kind").and_then(Value::as_str)? {
        "call" | "ai-call" | "voicemail-drop" => Some("sms"),
        "send" | "interactive" => channel,
        "review-request" | "invoice" => match step.get("channels").and_then(Value::as_array).map(Vec::as_slice) {
            Some([one]) => one.as_str(),
            Some(_) => None,
            None => channel,
        },
        _ => None,
    };
    Some(if channel? == "mms" { "sms" } else { channel? }).filter(|channel| !matches!(*channel, "email" | "social-comment"))
}

async fn has_account(ctx: &Ctx, channel: &str) -> Result<bool, Error> {
    let CallResult::Ok { data, .. } = ctx.tools().call(NUMBERS_READER, json!({ "channel": channel })).await? else { return Ok(true) };
    Ok(data.get("channelAccounts").and_then(Value::as_array).is_none_or(|accounts| accounts.iter().any(|a| text_of(a, "status") != "disconnected")))
}

pub async fn unready_problems(ctx: &Ctx, scope: &Scope, definition: &Value) -> Result<Vec<Value>, Error> {
    let steps = live_steps(definition);
    let at = |step: &Value, field: &str, message: String| at_step(text_of(step, "id"), field, message);
    let mut out: Vec<Value> = Vec::new();
    for step in &steps {
        if text_of(step, "kind") != "book-appointment" || text_of(step, "when") != "given" {
            continue;
        }
        let Some(start) = step.get("start").filter(|start| merge_fields(start).is_empty()) else { continue };
        if let BookingStart::Problem(why) = booking_start(start.as_str().unwrap_or("")) {
            out.push(at(step, ".start", format!("The time to book in step {} {why}, so the step would book nothing. Give {GIVEN_TIME_FORMS}.", text_of(step, "id"))));
        }
    }
    if scope.sub_account_id.is_none() {
        return Ok(out);
    }
    out.extend(disconnected_problems(ctx, definition, true).await?);
    out.extend(from_address_problems(ctx, definition, &steps).await?);
    out.extend(unfit_agent_problems(ctx, scope, definition).await?);
    let mut accounts: HashMap<&str, bool> = HashMap::new();
    let mut lines: Option<Vec<Value>> = None;
    for step in &steps {
        let id = text_of(step, "id");
        if text_of(step, "kind") == "ai-call"
            && let CallResult::Err(error) = ctx.tools().call(AGENT_READER, json!({ "id": step["agentId"] })).await?
            && error.code == ErrorCode::NotFound
        {
            out.push(at(step, ".agentId", format!("The Live AI agent step {id} calls with is not found; choose another.")));
        }
        let named = step.get("channelAccountId").and_then(Value::as_str).filter(|id| !id.is_empty());
        if matches!(step.get("kind").and_then(Value::as_str), Some("call" | "ai-call" | "voicemail-drop")) {
            if lines.is_none() {
                lines = match ctx.tools().call(CALLING_NUMBERS_READER, json!({ "includeWhatsApp": true })).await? {
                    CallResult::Ok { data, .. } => data.get("numbers").and_then(Value::as_array).cloned(),
                    CallResult::Err(_) => None,
                };
            }
            let calls = |n: &&Value| n.get("canCall") == Some(&Value::Bool(true));
            let there: Option<&[Value]> = lines.as_deref();
            let path = format!("definition.steps.{id}.channelAccountId");
            let why = match (there, named) {
                (Some(all), Some(number)) if !out.iter().any(|p| p["path"] == path.as_str()) => match all.iter().find(|n| n["id"] == number) {
                    Some(n) if !calls(&n) => Some(format!("{} cannot place calls, so step {id} would fail for everyone; choose another number.", n["number"].as_str().unwrap_or("This number"))),
                    Some(_) => None,
                    None => Some(format!("The number that step {id} calls from is no longer in this Sub-account, so it would fail for everyone; choose another number.")),
                },
                _ => None,
            };
            if let Some(why) = why {
                out.push(at(step, ".channelAccountId", why));
                continue;
            }
        }
        let Some(channel) = only_channel(step).filter(|channel| named.is_none() && *channel != "sms") else { continue };
        if !accounts.contains_key(channel) {
            accounts.insert(channel, has_account(ctx, channel).await?);
        }
        if accounts[channel] {
            continue;
        }
        out.push(at(step, "", format!("This Sub-account has no {} account, so step {id} cannot send. Connect one in Settings › Channels.", channel_words(channel))));
    }
    Ok(out)
}

async fn no_number_warnings(ctx: &Ctx, steps: &[Value]) -> Result<Vec<Value>, Error> {
    let unnamed = |step: &&Value| only_channel(step) == Some("sms") && step["channelAccountId"].as_str().is_none_or(str::is_empty);
    let (calls, texts): (Vec<&Value>, Vec<&Value>) = steps.iter().filter(unnamed).partition(|s| matches!(text_of(s, "kind"), "call" | "ai-call" | "voicemail-drop"));
    let mut out = Vec::new();
    let mut warn = |of: &[&Value], what: &str, number: &str| {
        let (count, s) = (of.len(), if of.len() == 1 { "" } else { "s" });
        let step = Some(of[0]).filter(|_| count == 1).and_then(|s| s["id"].as_str());
        out.push(problem(step, None, step.map_or("definition.steps".to_owned(), |id| format!("definition.steps.{id}")), format!("{count} {what}{s} won't {} until you connect a number{number}.", if what == "text" { "send" } else { "go out" })));
    };
    if !texts.is_empty() && !has_account(ctx, "sms").await? {
        warn(&texts, "text", "");
    }
    if !calls.is_empty()
        && let CallResult::Ok { data, .. } = ctx.tools().call(CALLING_NUMBERS_READER, json!({ "includeWhatsApp": true })).await?
        && !data["numbers"].as_array().into_iter().flatten().any(|n| n["canCall"] == true)
    {
        warn(&calls, "call", " that can call");
    }
    Ok(out)
}

fn channel_words(channel: &str) -> &str {
    match channel {
        "whatsapp" => "WhatsApp",
        "facebook" => "Messenger",
        "instagram" => "Instagram",
        "telegram" => "Telegram",
        "tiktok" => "TikTok",
        "live-chat" => "live chat",
        _ => "such Channel",
    }
}

const TAGS_OF_THE_APP: [&str; 2] = ["webinar: ", "chat spam review"];

fn adds_tag(step: &Value, called: &[String], sub_account_id: &str) -> bool {
    match step.get("kind").and_then(Value::as_str) {
        _ if disabled(step) => false,
        Some("tags") => {
            let tags = strings(step.get("tags"));
            text_of(step, "action") == "add" && tags.iter().any(|tag| !merge_fields(&json!(tag)).is_empty() || called.contains(&js_lower_trim(tag)))
        }
        Some("copy-contact") => step.get("toSubAccountId").and_then(Value::as_str) == Some(sub_account_id),
        Some("tool" | "ai" | "code") => {
            let said = step.to_string().to_lowercase();
            said.contains("tags") && called.iter().any(|name| said.contains(name.as_str()))
        }
        _ => false,
    }
}

async fn unset_tag_warnings(ctx: &Ctx, scope: &Scope, definition: &Value) -> Result<Vec<Value>, Error> {
    let Some(sub) = &scope.sub_account_id else { return Ok(Vec::new()) };
    let own = steps_of(definition);
    let looks = |step_id: &str| own.iter().any(|s| s.get("id").and_then(Value::as_str) == Some(step_id) && !disabled(s) && text_of(s, "kind") != "tags");
    let mut sought: Vec<UseOf> = Vec::new();
    for tag in uses_in("", "", definition) {
        let name = js_lower_trim(&tag.ref_);
        let settled = TAGS_OF_THE_APP.iter().any(|of_app| name.starts_with(of_app)) || !merge_fields(&json!(name)).is_empty();
        if tag.kind == "tag" && !settled && tag.step_id.as_deref().is_none_or(looks) && !sought.iter().any(|other| js_lower_trim(&other.ref_) == name) {
            sought.push(tag);
        }
    }
    if sought.is_empty() {
        return Ok(Vec::new());
    }
    let place = [Param::from(&scope.account_id), Param::from(sub)];
    let names: Vec<String> = sought.iter().map(|tag| tag.ref_.clone()).collect();
    let unworn = db_of(ctx)?
        .query(
            "SELECT x.n - 1 AS n, to_jsonb(ARRAY[x.name, coalesce(t.name, x.name)] || coalesce(t.former_names, '{}')) AS called
               FROM unnest($3::text[]) WITH ORDINALITY AS x(name, n)
               LEFT JOIN tags t ON t.account_id = $1 AND t.sub_account_id = $2 AND t.id = public.tag_called($2, $1, x.name)
              WHERE NOT EXISTS (SELECT 1 FROM record_tags rt JOIN records r ON r.sub_account_id = rt.sub_account_id AND r.account_id = rt.account_id AND r.id = rt.record_id AND r.deleted_at IS NULL
                                 WHERE rt.sub_account_id = $2 AND rt.account_id = $1 AND rt.tag_id = t.id)
              ORDER BY x.n",
            &[place[0].clone(), place[1].clone(), Param::array(&names)],
        )
        .await?;
    if unworn.is_empty() {
        return Ok(Vec::new());
    }
    let CallResult::Ok { data, .. } = ctx.tools().call(AGENTS_READER, json!({ "limit": 200 })).await? else { return Ok(Vec::new()) };
    let live = |agent: &&Value| text_of(agent, "status") == "live";
    let by_agents: Vec<String> = data.get("agents").and_then(Value::as_array).into_iter().flatten().filter(live).flat_map(|agent| strings(agent.get("settableTags"))).map(|tag| js_lower_trim(&tag)).collect();
    let published = db_of(ctx)?
        .query(
            "SELECT definition -> 'builder' -> 'definition' -> 'steps' AS steps FROM engine.workflow_version WHERE account_id = $1 AND (sub_account_id = $2 OR sub_account_id IS NULL) AND retired_at IS NULL",
            &place,
        )
        .await?;
    let mut steps = own;
    steps.extend(published.iter().filter_map(|row| row.value("steps").as_array().cloned()).flatten());
    let mut out: Vec<Value> = Vec::new();
    for row in &unworn {
        let Some(tag) = row.i64("n").and_then(|n| usize::try_from(n).ok()).and_then(|n| sought.get(n)) else { continue };
        let called: Vec<String> = strings(Some(&row.value("called"))).iter().map(|name| js_lower_trim(name)).collect();
        if called.iter().any(|name| by_agents.contains(name)) || steps.iter().any(|step| adds_tag(step, &called, sub)) {
            continue;
        }
        let at = match (&tag.step_id, &tag.trigger_id) {
            (Some(id), _) => format!("definition.steps.{id}"),
            (None, id) => format!("definition.triggers.{}", id.as_deref().unwrap_or("")),
        };
        let said = format!("Nobody has the tag \"{}\" and nothing adds it, so looking for it never finds anyone. Add the tag by hand, or with a step in a workflow.", tag.ref_);
        out.push(problem(tag.step_id.as_deref(), tag.trigger_id.as_deref(), at, said));
    }
    Ok(out)
}

pub async fn readiness_warnings(ctx: &Ctx, scope: &Scope, definition: &Value) -> Result<Vec<Value>, Error> {
    let steps = live_steps(definition);
    let at = |step: &Value, message: String| at_step(text_of(step, "id"), "", message);
    let mut out: Vec<Value> = unmade_wait_warnings(definition);
    for step in loose_steps(definition).iter().filter(|s| text_of(s, "kind") != "goal") {
        out.push(at(step, "No trigger and no step leads to this step, so nobody ever reaches it.".to_owned()));
    }
    if triggers_of(definition).is_empty() {
        out.push(problem(None, None, "definition.triggers".to_owned(), "Nothing will start this workflow: it has no trigger. Add one, unless you add Contacts to it yourself or from another workflow.".to_owned()));
    }
    for step in &steps {
        let id = text_of(step, "id");
        out.extend(clashing(step).into_iter().map(|(path, message)| at_step(id, &format!(".{path}"), message)));
        out.extend(unknown_settings(step).into_iter().map(|(name, _)| {
            at(step, match name.as_str() {
                "agent.webSearch" => format!("Step {id} was set to search the web. Only the assistant can, for the person asking it in the app, so the workflow runs without searching. The setting goes when you change the step."),
                _ => format!("Step {id} carries a setting that does nothing, \"{name}\". The workflow runs without it, and it goes when you change the step."),
            })
        }));
    }
    for trigger in &triggers_of(definition) {
        let id = text_of(trigger, "id");
        out.extend(unknown_settings(trigger).into_iter().map(|(name, _)| at_trigger(id, &format!(".options.{name}"), format!("This trigger carries a setting that does nothing, \"{name}\". The workflow runs without it, and it goes when you change the trigger."))));
    }
    out.extend(blank_warnings(definition));
    out.extend(crate::agent_tool::warnings(definition));
    out.extend(steps.iter().filter_map(|step| Some(at(step, format!("Step {} asks for \"{}\" as an answer. Whoever sends that word alone gets no more messages on this Channel, and the workflow doesn't hear the answer. Ask for another word.", text_of(step, "id"), opt_out_asked(step)?)))));
    out.extend(every_invoice_warnings(definition, &steps));
    for trigger in &triggers_of(definition) {
        if text_of(trigger, "kind") != "schedule" {
            continue;
        }
        let options = options_of(trigger);
        let Some(day) = once_date(&options) else { continue };
        let zone = workflow_zone(definition, place_zone_of(ctx).await?.as_deref());
        if next_scheduled(&options, &zone, ctx.now()).is_some() {
            continue;
        }
        let time = options.get("at").and_then(Value::as_str).map(|at| format!(" at {at}")).unwrap_or_default();
        let id = text_of(trigger, "id");
        out.push(at_trigger(id, ".options.date", format!("This schedule runs once on {day}{time} ({zone}), which has passed, so it starts no one. Choose a day still to come.")));
    }
    if scope.sub_account_id.is_none() {
        return Ok(out);
    }
    out.extend(free_line_warnings(ctx, definition, &steps).await?);
    out.extend(no_number_warnings(ctx, &steps).await?);
    let asking: Vec<&Value> = steps.iter().filter(|s| text_of(s, "kind") == "review-request" && s.get("collectorId").is_none_or(Value::is_null)).collect();
    if !asking.is_empty()
        && let CallResult::Ok { data, .. } = ctx.tools().call(REVIEW_SETTINGS_READER, json!({})).await?
        && let Some(why) = data.get("linkProblem").and_then(Value::as_str)
    {
        for step in asking {
            out.push(at(step, format!("Step {} will send no review request. {why}", text_of(step, "id"))));
        }
    }
    out.extend(unset_tag_warnings(ctx, scope, definition).await?);
    for step in steps.iter().filter(|s| text_of(s, "kind") == "approval" && text_of(s, "about") != "post") {
        let id = text_of(step, "id");
        for user_id in strings(step.get("approverIds")) {
            let user = user_in_sub_account(db_of(ctx)?, &place_of(scope), &user_id).await?;
            if user.ok && !user_access(db_of(ctx)?, &place_of(scope), &user_id).await?.is_some_and(|access| access.may("workflows", RoleAction::View)) {
                out.push(at(step, format!("{} can't answer step {id}: their Role can't open workflows. With nobody else named, it goes to the Owner and Admins.", user.name)));
            }
        }
    }
    let texting: Vec<&Value> = steps.iter().filter(|s| text_of(s, "kind") == "notify" && s.get("sms") == Some(&Value::Bool(true))).collect();
    if !texting.is_empty()
        && let CallResult::Ok { data, .. } = ctx.tools().call(USERS_READER, json!({ "limit": 200 })).await?
    {
        let stand_ins = owners_and_admins(db_of(ctx)?, &place_of(scope)).await?;
        let users = data.get("users").and_then(Value::as_array).cloned().unwrap_or_default();
        let me = &ctx.tenant.principal.id;
        for step in texting {
            let to = step.get("to").and_then(Value::as_array).cloned().unwrap_or_default();
            let told = |id: &str| to.iter().any(|t| t.get("userId").and_then(Value::as_str) == Some(id) || (t.as_str() == Some("owner") && stand_ins.iter().any(|s| s == id)));
            for user in &users {
                let id = text_of(user, "id");
                let known = id == me || !user.get("beyondReach").is_none_or(Value::is_null);
                if known && user.get("phone").is_none_or(Value::is_null) && told(id) {
                    let name = user.get("name").and_then(Value::as_str).unwrap_or("A User");
                    out.push(at(step, format!("{name} has no phone number in their profile, so step {} tells them in the app and not by text.", text_of(step, "id"))));
                }
            }
        }
    }
    let texts_too: Vec<&Value> = steps.iter().filter(|s| only_channel(s).is_none() && has_sms(s.get("channels")) == Some(true)).collect();
    if !texts_too.is_empty() && !has_account(ctx, "sms").await? {
        for step in texts_too {
            let id = text_of(step, "id");
            out.push(at(step, format!("This Sub-account has no phone number yet, so step {id} does not go out by text. Buy one in Settings › Phone numbers.")));
        }
    }
    Ok(out)
}

pub async fn lacked_right(ctx: &Ctx, scope: &Scope, step: &Value, every: bool) -> Result<Option<(String, RoleAction)>, Error> {
    let kind = text_of(step, "kind");
    let mut needs: Vec<(String, RoleAction)> = step_rights(kind).unwrap_or_default().into_iter().filter_map(|r| RoleAction::parse(r.action).map(|a| (r.module.to_owned(), a))).collect();
    let tools = catalogue();
    let names: Vec<String> = if kind == "tool" {
        vec![text_of(step, "tool").to_owned()]
    } else if every {
        tools_of_step(step).into_iter().map(str::to_owned).collect()
    } else if kind == "approval" && text_of(step, "about") == "post" {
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
        needs.push((kind_spec(text_of(step, "recordKind")).module.clone(), RoleAction::Create));
    }
    if kind == "book-appointment"
        && let Some(status) = step.get("status").and_then(Value::as_str)
        && status.to_lowercase() != "booked"
    {
        needs.push(("calendars".to_owned(), RoleAction::Edit));
    }
    if kind == "opportunity" && text_of(step, "action") == "remove" {
        needs.push(("opportunities".to_owned(), RoleAction::Delete));
    }
    if kind == "send" && step.get("mediaFileIds").and_then(Value::as_array).is_some_and(|l| !l.is_empty()) {
        needs.push(("media".to_owned(), RoleAction::View));
    }
    if kind == "ai" && text_of(step, "task") == "agent" && step.get("agent").and_then(|a| a.get("liveAgentId")).is_some() {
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
    format!("workflow-stopped:{workflow_id}:")
}

pub fn without_key(workflow_id: &str) -> String {
    format!("workflow-without:{workflow_id}:")
}

pub fn unreadable_key(workflow_id: &str) -> String {
    format!("workflow-unreadable:{workflow_id}")
}

pub fn let_in_once_key(workflow_id: &str) -> String {
    format!("workflow-let-in-once:{workflow_id}")
}

pub fn right_words(module: &str, action: RoleAction) -> String {
    right_in_words(module, action.as_str())
}

fn names_answers(name: &str) -> bool {
    let read = name.split('|').next().unwrap_or("").trim();
    read == "trigger.answers" || read.starts_with("trigger.answers.")
}

pub async fn require_step_rights(ctx: &Ctx, scope: &Scope, definition: &Value) -> Result<(), Error> {
    let mut missing: Vec<FieldProblem> = Vec::new();
    let asks = triggers_of(definition).iter().filter_map(|t| trigger_spec(t.get("kind")?.as_str()?)).any(|spec| spec.facts.iter().any(|f| f.name == "answers"));
    for step in &live_steps(definition) {
        if let Some((module, action)) = lacked_right(ctx, scope, step, false).await? {
            let id = text_of(step, "id");
            missing.push(FieldProblem::new(format!("steps.{id}"), format!("Your Role does not allow you to {}, which step {id} needs.", right_words(&module, action))));
        } else if asks && merge_fields(step).iter().any(|name| names_answers(name)) && !may_do(ctx, scope, "contacts", RoleAction::View).await? {
            let id = text_of(step, "id");
            let right = right_words("contacts", RoleAction::View);
            missing.push(FieldProblem::new(format!("steps.{id}"), format!("Your Role does not allow you to {right}, which step {id} needs to use a form's answers.")));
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
        .filter(|t| text_of(t, "kind") == "schedule" && options_of(t).get("every").and_then(Value::as_str) == Some("once") && once_date(&options_of(t)).is_none())
        .collect();
    if undated.is_empty() {
        return Ok(Vec::new());
    }
    let zone = workflow_zone(definition, place_zone_of(ctx).await?.as_deref());
    let mut out: Vec<Value> = Vec::new();
    for trigger in &undated {
        let options = options_of(trigger);
        let Some(at) = next_scheduled(&options, &zone, ctx.now()) else { continue };
        let time = options.get("at").and_then(Value::as_str).map(|at| format!(" at {at}")).unwrap_or_default();
        let id = text_of(trigger, "id");
        out.push(at_trigger(id, ".options.date", format!( "This schedule runs once and names no day, as it did when this version was published: it runs on {}{time} ({zone}). A new publish of it needs a day.", madops_base::shared::wall_clock::date_of(at, &zone).as_str()),
        ));
    }
    Ok(out)
}
