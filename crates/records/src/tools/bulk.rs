// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use futures::future::{BoxFuture, join_all};
use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, CallResult, ChangeLine, CheckFor, CheckedFor, Ctx, NestedCallOptions, kept};
use madops_base::db::{Database, Db, Param, Row, TxOptions, database_now};
use madops_base::error::{Error, ErrorCode, NeedsPerson, ToolError};
use madops_base::indexmap::IndexSet;
use madops_base::json::{canonical_json, iso_ms, num, parse_instant_ms};
use madops_base::kit::uuidv7;
use madops_base::outbox::{ActionInput, AppendOptions, WORK_REFERENCE, append_action};
use madops_base::permission::{CheckedTool, PermissionCheck, PermissionDecision, PermissionRequest, Right};
use madops_base::record::{
    AGENT_BULK_LIMIT, EXAMPLE_ID, FieldDef, FollowTally, ID, ListFields, LoadFields, Place, QueryOptions, RECORD_KIND, SaveOptions, StateChange, acting_user, asked_selection, changed,
    check_operators, check_value, db_of, ensure_tags, fields_said_empty, find_records, follow_summaries, forbidden, hidden_keys, hooks_of, invalid, is_admin, json_param, keep_asked_selection,
    list_filter_env, list_viewer, load_fields, lock_owner_change, may_do_to_record, not_found, one, place_of, query_records, record_tool, require_staff, resolve_kind, resolve_smart_list,
    role_allows, rows, save_states, SharedState, state_of, TagRow, tag_names, tags_called, tally_follow_ons, text, unseen_ids, went_without_words, without_item,
};
use madops_base::record::{ahead_of, asked_ahead, cancel_ahead};
use madops_base::runtime::{BatchCall, BeforeRelease, CallOptions, Runtime};
use madops_base::seams::engine::unsettled_sends;
use madops_base::shared::person_name::{one_line, quote};
use madops_base::shared::wall_clock::in_words;
use madops_base::shared::wallet_refusal::on_agency;
use madops_base::shared::{OpenHours, is_time_zone, js, shut_until, text_charge, with_footer};
use madops_base::tenant::{Principal, PrincipalKind, RIGHTS_NOW, TenantContext, Work, is_internal_agent};
use madops_base::tool::{ActionClass, Calls, CostEstimate, Permission, RoleAction, SensitiveKind, Sensitivity, Surface, TakesAway, Tool, handler};
use madops_base::words::right_in_words;
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::schemas::{bulk_action, bulk_job, bulk_result, selection};
use crate::tools::any::tool_of;
use crate::tools::kind_names::is_kind_tool;
use crate::types::Records;
use madops_base::digest::hex;
use madops_base::json::object_of as object;
use madops_base::json::str_of as str_at;
use madops_base::json::strings;

pub const POLL_MS: u64 = 250;

const STALE_DAYS: i64 = 3;
const DAY_MS: i64 = 86_400_000;

const OPEN: [&str; 4] = ["scheduled", "queued", "running", "waiting"];
const ROUND: i64 = 250;
const IN_FLIGHT: i64 = 1000;
const DRAIN_MS: u64 = 3_000;
const LANES: usize = 6;
const LANE_MIN: usize = 25;
const IN_FLIGHT_WINDOW: i64 = 2 * IN_FLIGHT;
const RECHECK_MS: i64 = 60_000;
const JOB_STOPPED: &str = "The bulk send was cancelled before this message was queued.";
const WALLET_ATTENTION: &str = "records.bulk-send.wallet";
const SMS_ESTIMATE: &str = "phone.sms.estimate";
const PHONE_LOOKUP: &str = "phone-lookups.run";

fn is_open(status: &str) -> bool {
    OPEN.contains(&status)
}

fn js_text(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Number(n)) => n.as_f64().map_or_else(|| n.to_string(), |f| madops_base::json::js_number(f)),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Array(items)) => items.iter().map(|item| if item.is_null() { String::new() } else { js_text(Some(item)) }).collect::<Vec<_>>().join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

fn hh_mm() -> Schema {
    z::string().regex(r"^([01]\d|2[0-3]):[0-5]\d$", Some("A time of day written HH:MM."))
}

fn send_window() -> Schema {
    z::object([
        ("days", z::array(z::number().int().min(0).max(6)).min(1).max(7).describe("The weekdays it may send on: 0 Sunday to 6 Saturday.")),
        ("opens", hh_mm()),
        ("closes", hh_mm()),
        ("timeZone", z::string().min(1).max(64).describe("The IANA time zone its hours are read in (the Sub-account's, as the caller names it).")),
    ])
    .describe("A send goes only inside these hours on these weekdays; a batch due outside waits for the next opening.")
}

fn kind_bulk_input() -> Vec<(&'static str, Schema)> {
    vec![
        ("selection", selection()),
        ("action", bulk_action()),
        ("batch", z::object([("size", z::number().int().min(1).max(100_000)), ("everyMinutes", z::number().int().min(1).max(366 * 24 * 60))]).optional()),
        ("startAt", z::bounded_offset_instant().optional()),
        ("window", send_window().optional()),
        (
            "zones",
            z::array(z::object([("zone", z::string().min(1).max(64)), ("at", z::bounded_offset_instant().optional()), ("ids", z::array(ID.clone()).min(1).max(100_000))])).max(500).optional(),
        ),
    ]
}

fn sender_schema() -> Schema {
    z::object([
        ("kind", z::enumeration(&["user", "connected-assistant", "in-app-assistant", "routine"])),
        ("id", z::string().min(1)),
        ("onBehalfOf", z::string().min(1).optional()),
        ("tool", z::string().min(1)),
    ])
}

fn status_enum() -> Schema {
    z::enumeration(&["scheduled", "queued", "running", "waiting", "finished", "cancelled"])
}

fn kept_window(window: Option<&Value>, zones: Option<&Vec<Value>>, send: bool) -> Result<Option<Value>, ToolError> {
    if window.is_none() && zones.is_none() {
        return Ok(None);
    }
    if !send {
        return Err(invalid(if window.is_none() { "zones" } else { "window" }, "Only a send keeps to a send window or its recipients' time zones."));
    }
    if let Some(window) = window {
        let zone = str_at(window, "timeZone").unwrap_or_default();
        if !is_time_zone(zone) {
            return Err(invalid("window.timeZone", format!("{zone} is not a time zone: name one such as Europe/London.")));
        }
        if str_at(window, "opens").unwrap_or_default() >= str_at(window, "closes").unwrap_or_default() {
            return Err(invalid("window.closes", "The window closes after it opens, on the same day."));
        }
    }
    for (i, group) in zones.into_iter().flatten().enumerate() {
        let zone = str_at(group, "zone").unwrap_or_default();
        if !is_time_zone(zone) {
            return Err(invalid(format!("zones.{i}.zone"), format!("{zone} is not a time zone: name one such as Europe/London.")));
        }
    }
    let kept = window.map(|window| {
        let mut days: Vec<i64> = Vec::new();
        for day in window.get("days").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_i64) {
            if !days.contains(&day) {
                days.push(day);
            }
        }
        days.sort_unstable();
        let mut out = window.as_object().cloned().unwrap_or_default();
        out.insert("days".into(), json!(days));
        Value::Object(out)
    });
    let zone = window
        .and_then(|w| str_at(w, "timeZone"))
        .or_else(|| zones.and_then(|z| z.first()).and_then(|g| str_at(g, "zone")))
        .unwrap_or("UTC");
    Ok(Some(json!({ "window": kept, "zoned": zones.map_or(0, Vec::len) > 0, "zone": zone })))
}

fn right_of(module: &str, action: &Value) -> (String, RoleAction) {
    let (module, right) = match str_at(action, "type") {
        Some("delete") => (module, RoleAction::Delete),
        Some("enrol") => ("workflows", RoleAction::Edit),
        Some("send") => ("conversations", RoleAction::Send),
        Some("review-request") => ("reputation", RoleAction::Send),
        _ => (module, RoleAction::Edit),
    };
    (module.to_owned(), right)
}

fn one_record_tools(records: &Records, kind: &str, action: &Value) -> Vec<String> {
    let own = |action: &str| tool_of(kind, action).ok().filter(|name| records.tool(name).is_some()).unwrap_or_else(|| format!("records.{action}"));
    let any_or_own = |action: &str| {
        let any = format!("records.{action}");
        let own = own(action);
        if own == any { vec![any] } else { vec![any, own] }
    };
    match (kind, str_at(action, "type").unwrap_or_default(), str_at(action, "field").unwrap_or_default()) {
        (_, "enrol", _) => vec!["workflows.enrol".to_owned()],
        (_, "send", _) => vec!["conversations.send".to_owned()],
        (_, "review-request", _) => vec!["review-requests.send".to_owned()],
        ("opportunity" | "project", "update", "ownerId") => [any_or_own("owner.set"), vec![own("update")]].concat(),
        (_, "update", "ownerId") => any_or_own("owner.set"),
        ("opportunity", "update", "stageId") => vec!["opportunities.move".to_owned()],
        ("opportunity", "update", "status") => vec!["opportunities.status.set".to_owned()],
        ("booking", "update", _) => vec!["calendars.bookings.update".to_owned()],
        ("product", what @ ("update" | "delete"), _) => vec![format!("payments.products.{what}")],
        ("affiliate", "update", _) => vec!["affiliates.update".to_owned()],
        ("affiliate", "delete", _) => vec!["affiliates.remove".to_owned()],
        (_, what @ ("update" | "delete"), _) => vec![own(what)],
        (_, tags, _) => any_or_own(tags),
    }
}

fn action_words(action: &Value, count: usize, one: &str, many: &str, workflow: Option<&str>) -> String {
    let upper = |text: &str| {
        let mut chars = text.chars();
        chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
    };
    let n = format!("{count} {}", upper(if count == 1 { one } else { many }));
    let tags = || {
        let length = action.get("tags").and_then(Value::as_array).map_or(0, Vec::len);
        if length == 1 { "a tag".to_owned() } else { format!("{length} tags") }
    };
    match str_at(action, "type").unwrap_or_default() {
        "delete" => format!("Delete {n}"),
        "tags.add" => format!("Add {} to {n}", tags()),
        "tags.remove" => format!("Remove {} from {n}", tags()),
        "update" => {
            if action.get("value") == Some(&Value::Null) {
                format!("Clear a field on {n}")
            } else {
                format!("Change a field on {n}")
            }
        }
        "enrol" => match workflow {
            Some(name) => format!("Enrol {n} in the workflow {}", quote(&one_line(name))),
            None => format!("Enrol {n} in a workflow"),
        },
        "send" => format!("Send {} to {n}", if str_at(action, "channel") == Some("sms") { "an SMS" } else { "an email" }),
        _ => format!("Ask {n} for a review"),
    }
}

fn destructive(action: &Value) -> bool {
    match str_at(action, "type") {
        Some("delete" | "tags.remove") => true,
        Some("update") => action.get("value") == Some(&Value::Null),
        _ => false,
    }
}

async fn checked_owner(db: &Db, place: &Place, input: Option<&Value>) -> Result<Option<String>, Error> {
    if input == Some(&Value::Null) {
        return Ok(None);
    }
    let Ok(Some(Value::String(id))) = ID.parse_opt(input) else { return Err(invalid("action.value", "Give the id of a User.").into()) };
    require_staff(db, place, &id, "action.value").await?;
    Ok(Some(id))
}

async fn checked_field(db: &Db, place: &Place, def: &FieldDef, input: Option<&Value>) -> Result<Value, Error> {
    let value = check_value(def, input.unwrap_or(&Value::Null), "action.value")?;
    if def.type_ == "users" {
        if let Value::Array(users) = &value {
            for user in users {
                checked_owner(db, place, Some(user)).await?;
            }
        }
    }
    Ok(value)
}

async fn check_action(ctx: &Ctx, place: &Place, kind: &str, action: &Value) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let has = |key: &str| action.get(key).is_some();
    let channel = str_at(action, "channel");
    match str_at(action, "type").unwrap_or_default() {
        "tags.add" | "tags.remove" => {
            tag_names(&strings(action.get("tags")), "action.tags")?;
            Ok(())
        }
        "send" => {
            if channel == Some("sms") && (has("emailTemplateId") || has("fromName")) {
                return Err(invalid(if has("emailTemplateId") { "action.emailTemplateId" } else { "action.fromName" }, "Only an email takes an email template or a sender name.").into());
            }
            if channel == Some("sms") && has("variables") {
                return Err(invalid("action.variables", "Only an email takes shared merge values.").into());
            }
            if channel == Some("sms") && has("replyTo") {
                return Err(invalid("action.replyTo", "Only an email takes a reply-to address.").into());
            }
            if has("emailTemplateVersion") && !has("emailTemplateId") {
                return Err(invalid("action.emailTemplateVersion", "Name the email template whose version to send.").into());
            }
            if has("previewText") && (channel != Some("email") || !has("emailTemplateId")) {
                return Err(invalid("action.previewText", "Only an email sent from a template takes preview text.").into());
            }
            let templated = channel == Some("email") && has("emailTemplateId");
            if !templated && js::trim(str_at(action, "body").unwrap_or_default()).is_empty() {
                return Err(invalid("action.body", "Write the message to send.").into());
            }
            if !templated && channel == Some("email") && js::trim(str_at(action, "subject").unwrap_or_default()).is_empty() {
                return Err(invalid("action.subject", "An email needs a subject.").into());
            }
            if channel == Some("sms") && has("from") {
                return Err(invalid("action.from", "A text goes from a number: name it in channelAccountId.").into());
            }
            if channel == Some("email") && has("channelAccountId") {
                return Err(invalid("action.channelAccountId", "An email goes from a sender address: name it in from.").into());
            }
            Ok(())
        }
        "update" => {
            let field = str_at(action, "field").unwrap_or_default();
            if field == "ownerId" {
                checked_owner(db, place, action.get("value")).await?;
                return Ok(());
            }
            if let Some(own) = hooks_of(kind).and_then(|hooks| hooks.bulk.clone()) {
                if own.fields.iter().any(|f| f == field) {
                    if ctx.visibility.hidden_fields.iter().any(|f| f == field) {
                        return Err(invalid("action.field", format!("There is no field \"{field}\" that can be set in bulk.")).into());
                    }
                    (own.check)(ctx.clone(), place.clone(), field.to_owned(), action.get("value").cloned().unwrap_or(Value::Null)).await?;
                    return Ok(());
                }
            }
            let defs = load_fields(db, place, Some(kind), LoadFields::default()).await?;
            let hidden = hidden_keys(&defs, &ctx.visibility);
            let def = defs.iter().find(|d| d.key == field);
            let Some(def) = def.filter(|d| !hidden.contains(&d.key)) else {
                return Err(invalid("action.field", format!("There is no field \"{field}\" that can be set in bulk.")).into());
            };
            checked_field(db, place, def, action.get("value")).await?;
            Ok(())
        }
        _ => Ok(()),
    }
}

async fn resolve(ctx: &Ctx, place: &Place, kind: &str, selection: &Value, count_only: bool, allow_empty: bool) -> Result<(Vec<String>, i64), Error> {
    let db = db_of(ctx)?;
    let ids = selection.get("ids").map(|ids| strings(Some(ids)));
    if ids.as_ref().is_some_and(Vec::is_empty) {
        return Err(invalid("selection", "No Records are selected.").into());
    }
    let mut filter: Option<Value> = None;
    let mut path = "selection.filter";
    if let Some(list_id) = str_at(selection, "smartListId") {
        let Some(opened) = resolve_smart_list(db, place, list_id, &list_viewer(&ctx.tenant, None), &ctx.visibility).await? else { return Err(not_found().into()) };
        if opened.list.kind != kind {
            return Err(invalid("selection.smartListId", format!("That smart list is of {} Records, not {kind}.", opened.list.kind)).into());
        }
        if !opened.broken.is_empty() {
            return Err(invalid("selection.smartListId", format!("The smart list names deleted fields: {}.", opened.broken.join(", "))).into());
        }
        filter = opened.list.filter.clone().filter(|f| !f.is_null());
        path = "selection.smartListId";
    } else if let Some(given) = selection.get("filter") {
        filter = Some(given.clone());
    }
    let env = list_filter_env(db, place, kind, ctx, ListFields { filter: filter.as_ref(), ..ListFields::default() }).await?;
    if selection.get("filter").is_some() {
        check_operators(&env, filter.as_ref(), path)?;
    }
    let all = filter.as_ref().is_none_or(|f| f.get("all").and_then(Value::as_array).is_some_and(Vec::is_empty));
    let mut options = QueryOptions::default();
    if let Some(ids) = ids {
        options.ids = Some(ids);
    } else if !all {
        options.filter = filter.as_ref();
        options.path = Some(path.to_owned());
    }
    if count_only {
        options.count_only = true;
    } else {
        options.uncounted = true;
    }
    let found = query_records(db, &env, &ctx.visibility, &options).await?;
    if !found.broken.is_empty() {
        return Err(invalid(path, format!("The filter names deleted fields: {}.", found.broken.join(", "))).into());
    }
    if found.count == 0 && !allow_empty {
        return Err(invalid("selection", "No Records are selected: none matches.").into());
    }
    Ok((found.ids, found.count))
}

fn ask_hash(input: &Value) -> String {
    let asked = json!({
        "kind": input.get("kind").cloned().unwrap_or(Value::Null),
        "selection": input.get("selection").cloned().unwrap_or(Value::Null),
        "action": input.get("action").cloned().unwrap_or(Value::Null),
        "batch": input.get("batch").cloned().unwrap_or(Value::Null),
        "startAt": input.get("startAt").cloned().unwrap_or(Value::Null),
    });
    hex(&Sha256::digest(canonical_json(&asked).as_bytes()))
}

async fn enrol_check(ctx: &Ctx, workflow_id: &str) -> Result<(String, bool), Error> {
    let answer = match ctx.tools().call("workflows.enrol.check", json!({ "workflowId": workflow_id })).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => {
            if error.code == ErrorCode::NotFound {
                return Err(invalid("action.workflowId", "There is no such workflow here.").into());
            }
            if error.code == ErrorCode::UnknownTool {
                return Err(invalid("action.workflowId", "Workflows are not set up here.").into());
            }
            return Err(Error::Tool(error));
        }
    };
    if answer.get("enrols").and_then(Value::as_bool) != Some(true) {
        return Err(invalid("action.workflowId", str_at(&answer, "reason").unwrap_or("This workflow does not take Records now.")).into());
    }
    Ok((str_at(&answer, "name").unwrap_or_default().to_owned(), answer.get("sends").and_then(Value::as_bool) == Some(true)))
}

enum Reads<'a> {
    Runtime(&'a Runtime, &'a TenantContext),
    Nested(&'a Ctx),
}

impl Reads<'_> {
    async fn read(&self, tool: &str, input: Value) -> Result<CallResult, Error> {
        match self {
            Self::Runtime(runtime, tenant) => {
                let mut options = CallOptions::new((*tenant).clone(), surface_of(tenant));
                options.our_prices = true;
                Ok(runtime.run(tool, input, options).await)
            }
            Self::Nested(ctx) => ctx.tools().call_with(tool, input, NestedCallOptions { our_prices: true, ..NestedCallOptions::default() }).await,
        }
    }
}

async fn priced(runtime: &Runtime, name: &str, input: &Value, tenant: &TenantContext) -> Result<Option<CostEstimate>, Error> {
    match runtime.quote(name, input, tenant, false).await? {
        Some(cost) => Ok(Some(cost)),
        None => runtime.estimate(name, input),
    }
}

async fn message_cost(runtime: &Runtime, tenant: &TenantContext, action: &Value, contact_id: Option<&str>, reads: Reads<'_>) -> Result<Option<CostEstimate>, Error> {
    let channel = str_at(action, "channel").unwrap_or_default();
    let body = str_at(action, "body").unwrap_or_default();
    let sample = json!({ "contactId": EXAMPLE_ID, "channel": channel, "body": body });
    let one = priced(runtime, "conversations.send", &sample, tenant).await?;
    let Some(one) = one else { return Ok(None) };
    let Some(contact_id) = contact_id.filter(|_| channel == "sms") else { return Ok(Some(one)) };
    let estimate = |input: Value| {
        let mut asked = json!({ "body": body, "contactId": contact_id });
        for (key, value) in object(input) {
            asked[key] = value;
        }
        async {
            Ok::<Option<Value>, Error>(match reads.read(SMS_ESTIMATE, asked).await? {
                CallResult::Ok { data, .. } => Some(data),
                CallResult::Err(_) => None,
            })
        }
    };
    let Some(first) = estimate(json!({})).await? else { return Ok(Some(one)) };
    let number_id = first.get("from").and_then(|from| from.get("channelAccountId")).and_then(Value::as_str).map(str::to_owned);
    let plain = match &number_id {
        None => first,
        Some(id) => estimate(json!({ "channelAccountId": id })).await?.unwrap_or(first),
    };
    let footer = str_at(&plain, "footer").filter(|f| !f.is_empty());
    let footed = match footer {
        Some(footer) => {
            let mut input = json!({ "body": with_footer(body, Some(footer)) });
            if let Some(id) = &number_id {
                input["channelAccountId"] = json!(id);
            }
            estimate(input).await?
        }
        None => None,
    };
    let segments_of = |v: &Value| v.get("segments").and_then(Value::as_f64);
    let segments = 1f64.max(segments_of(&plain).unwrap_or(1.0)).max(footed.as_ref().and_then(segments_of).unwrap_or(1.0));
    let lookup_sample = json!({ "contactId": contact_id, "phone": "+12025550100" });
    let lookup = if str_at(&plain, "lookup") == Some("needed") { priced(runtime, PHONE_LOOKUP, &lookup_sample, tenant).await? } else { None };
    let cost_of = |v: &Value| v.get("cost").filter(|c| !c.is_null()).cloned();
    let priced_cost = footed.as_ref().and_then(cost_of).or_else(|| cost_of(&plain));
    let priced_segments = match &footed {
        None => segments_of(&plain).unwrap_or(0.0),
        Some(footed) => segments_of(footed).unwrap_or(0.0),
    };
    let us = one.amount_micros as f64 / text_charge(body, None, None).units as f64;
    let contact = match &priced_cost {
        Some(cost) if str_at(cost, "currency") == Some(one.currency.as_str()) && priced_segments > 0.0 => cost.get("amountMicros").and_then(Value::as_f64).unwrap_or(f64::NAN) / priced_segments,
        _ => 0.0,
    };
    let segment = us.max(contact);
    let looked = lookup.as_ref().filter(|l| l.currency == one.currency).map_or(0, |l| l.amount_micros);
    let amount_micros = (segment * segments).round() as i64 + looked;
    if amount_micros == one.amount_micros {
        return Ok(Some(one));
    }
    let description = format!("{} ({} segment{}{})", one.description, madops_base::json::js_number(segments), if segments == 1.0 { "" } else { "s" }, if lookup.is_some() { ", with its lookup" } else { "" });
    Ok(Some(CostEstimate { amount_micros, currency: one.currency, description }))
}

async fn send_cost(records: &Records, ctx: &Ctx, action: &Value, ids: &[String]) -> Result<Option<CostEstimate>, Error> {
    let Some(one) = message_cost(records.runtime(), &ctx.tenant, action, ids.first().map(String::as_str), Reads::Nested(ctx)).await? else { return Ok(None) };
    let n = ids.len();
    let what = if str_at(action, "channel") == Some("email") { "emails" } else { "texts" };
    Ok(Some(CostEstimate { amount_micros: one.amount_micros * n as i64, currency: one.currency, description: format!("{n} {what} at most, {} each", one.description.to_lowercase()) }))
}

async fn counted_on_grant(db: &Db, place: &Place, job_id: &str) -> Result<i64, Error> {
    let sum = one(
        db,
        "SELECT coalesce(sum(grant_micros), 0)::text AS n FROM bulk_job_items WHERE sub_account_id = $1 AND account_id = $2 AND job_id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(job_id)],
    )
    .await?;
    Ok(sum.and_then(|row| row.i64("n")).unwrap_or(0))
}

#[derive(Clone, Debug, PartialEq)]
struct SpendRaise {
    approval_id: String,
    before: i64,
}

impl SpendRaise {
    fn of(value: &Value) -> Option<Self> {
        let approval_id = str_at(value, "approvalId")?.to_owned();
        Some(Self { approval_id, before: value.get("before").and_then(Value::as_f64).map_or(0, |n| n as i64) })
    }

    fn to_json(&self) -> Value {
        json!({ "approvalId": self.approval_id, "before": self.before })
    }
}

#[derive(Clone, Debug, PartialEq)]
struct JobRow {
    sub_account_id: String,
    account_id: String,
    id: String,
    kind: String,
    action: Value,
    status: String,
    total: i64,
    batch_size: Option<i64>,
    every_minutes: Option<i64>,
    next_batch_at: Option<i64>,
    start_at: Option<i64>,
    batch_at: Option<i64>,
    batch_left: Option<i64>,
    waiting_kind: Option<String>,
    waiting_detail: Option<String>,
    approval_id: Option<String>,
    approval_ask: Option<Value>,
    spend_approved: bool,
    by_person: bool,
    spend_raise: Option<SpendRaise>,
    created_at: i64,
    finished_at: Option<i64>,
    source: Value,
    sender_tool: Option<String>,
    started_with: Option<String>,
    paused_at: Option<i64>,
    send_window: Option<Value>,
    held_at: Option<i64>,
    principal_kind: String,
    principal_id: String,
    on_behalf_of: Option<String>,
    version: i64,
    done: i64,
    skipped: i64,
    failed: i64,
    not_started: i64,
    reasons: Value,
}

impl JobRow {
    fn of(row: &Row) -> Self {
        let json = |column: &str| Some(row.value(column)).filter(|v| !v.is_null());
        Self {
            sub_account_id: row.string("sub_account_id"),
            account_id: row.string("account_id"),
            id: row.string("id"),
            kind: row.string("kind"),
            action: row.value("action"),
            status: row.string("status"),
            total: row.i64("total").unwrap_or(0),
            batch_size: row.i64("batch_size"),
            every_minutes: row.i64("every_minutes"),
            next_batch_at: row.ms("next_batch_at"),
            start_at: row.ms("start_at"),
            batch_at: row.ms("batch_at"),
            batch_left: row.i64("batch_left"),
            waiting_kind: row.str("waiting_kind"),
            waiting_detail: row.str("waiting_detail"),
            approval_id: row.str("approval_id"),
            approval_ask: json("approval_ask"),
            spend_approved: row.bool("spend_approved").unwrap_or(false),
            by_person: row.bool("by_person").unwrap_or(false),
            spend_raise: json("spend_raise").and_then(|v| SpendRaise::of(&v)),
            created_at: row.ms("created_at").unwrap_or(0),
            finished_at: row.ms("finished_at"),
            source: row.value("source"),
            sender_tool: row.str("sender_tool"),
            started_with: row.str("started_with"),
            paused_at: row.ms("paused_at"),
            send_window: json("send_window"),
            held_at: row.ms("held_at"),
            principal_kind: row.string("principal_kind"),
            principal_id: row.string("principal_id"),
            on_behalf_of: row.str("on_behalf_of"),
            version: row.i64("version").unwrap_or(0),
            done: row.i64("done").unwrap_or(0),
            skipped: row.i64("skipped").unwrap_or(0),
            failed: row.i64("failed").unwrap_or(0),
            not_started: row.i64("not_started").unwrap_or(0),
            reasons: row.value("reasons"),
        }
    }

    fn action_type(&self) -> &str {
        str_at(&self.action, "type").unwrap_or_default()
    }

    fn place(&self) -> Place {
        Place::new(&self.sub_account_id, &self.account_id)
    }

    fn work(&self) -> Option<Work> {
        Some(Work { kind: "bulk-job".to_owned(), id: self.id.clone() })
    }

    fn kind_tool(&self) -> Option<&String> {
        self.started_with.as_ref().filter(|tool| is_kind_tool(tool))
    }

    fn listed_as(&self) -> Option<String> {
        self.sender_tool.as_ref().or(self.started_with.as_ref()).filter(|tool| !is_kind_tool(tool)).cloned()
    }
}

macro_rules! job_columns {
    () => {
        "j.sub_account_id, j.account_id, j.id, j.kind, j.action, j.status, j.total, j.batch_size, j.every_minutes, j.next_batch_at, j.start_at, j.batch_at,
    j.batch_left, j.waiting_kind, j.waiting_detail, j.approval_id, j.approval_ask, j.spend_approved, j.by_person, j.spend_raise, j.principal_kind, j.principal_id, j.on_behalf_of,
    j.version, j.source, j.sender_tool, j.started_with, j.created_at, j.finished_at, j.paused_at, j.send_window, j.held_at"
    };
}

const JOB: &str = concat!(
    "SELECT ",
    job_columns!(),
    ",
    count(*) FILTER (WHERE i.outcome = 'done') AS done, count(*) FILTER (WHERE i.outcome = 'skipped') AS skipped,
    count(*) FILTER (WHERE i.outcome IN ('failed', 'conflict')) AS failed, count(*) FILTER (WHERE i.outcome = 'not-started') AS not_started,
    (SELECT jsonb_agg(r) FROM (SELECT f.reason, count(*) AS count FROM bulk_job_items f WHERE f.sub_account_id = j.sub_account_id AND f.account_id = j.account_id AND f.job_id = j.id
        AND f.outcome IN ('failed', 'conflict') AND f.reason IS NOT NULL GROUP BY f.reason ORDER BY 2 DESC, 1 LIMIT 3) r) AS reasons
  FROM bulk_jobs j LEFT JOIN bulk_job_items i ON i.sub_account_id = j.sub_account_id AND i.account_id = j.account_id AND i.job_id = j.id"
);
const GROUP: &str = "GROUP BY j.sub_account_id, j.account_id, j.id";
const JOB_ALONE: &str = concat!("SELECT ", job_columns!(), ", 0 AS done, 0 AS skipped, 0 AS failed, 0 AS not_started FROM bulk_jobs j");

fn waiting_of(row: &JobRow) -> Value {
    if let Some(paused) = row.paused_at.filter(|_| is_open(&row.status)) {
        return json!({ "kind": "paused", "detail": format!("Paused since {}: nothing more goes until it is resumed.", iso_ms(paused)) });
    }
    if row.status == "scheduled" {
        return json!({ "kind": "schedule", "detail": format!("It starts at {}.", row.start_at.map_or_else(|| "the time set".to_owned(), iso_ms)) });
    }
    match (&row.waiting_kind, &row.waiting_detail) {
        (Some(kind), detail) if row.status == "waiting" => json!({ "kind": kind, "detail": detail.clone().unwrap_or_default() }),
        (None, Some(why)) if !is_open(&row.status) => json!({ "kind": "ended", "detail": why }),
        _ => Value::Null,
    }
}

fn report_number(report: Option<&Value>, key: &str) -> Option<f64> {
    report.and_then(|r| r.get(key)).and_then(Value::as_f64)
}

fn reasons_of(row: &JobRow, report: Option<&Value>) -> Value {
    let of = |list: Option<&Value>| list.and_then(Value::as_array).cloned().unwrap_or_default();
    let mut all = of(Some(&row.reasons));
    for more in of(report.and_then(|r| r.get("reasons"))) {
        match all.iter_mut().find(|r| r["reason"] == more["reason"]) {
            Some(same) => same["count"] = json!(same["count"].as_i64().unwrap_or(0) + more["count"].as_i64().unwrap_or(0)),
            None => all.push(more),
        }
    }
    all.sort_by_key(|r| std::cmp::Reverse(r["count"].as_i64()));
    all.truncate(3);
    json!(all)
}

fn job_out(row: &JobRow, report: Option<&Value>) -> Value {
    let done = match report {
        Some(report) => report.get("done").and_then(Value::as_f64).unwrap_or(f64::NAN),
        None => row.done as f64,
    };
    let skipped = row.skipped as f64 + report_number(report, "skipped").unwrap_or(0.0);
    let failed = row.failed as f64 + report_number(report, "failed").unwrap_or(0.0);
    let not_started = row.not_started as f64 + report_number(report, "notStarted").unwrap_or(0.0);
    let progress = if row.total == 0 || row.status == "finished" { 100.0 } else { 100f64.min((((done + skipped + failed) / row.total as f64) * 1000.0).floor() / 10.0) };
    let mut out = json!({
        "id": row.id,
        "kind": row.kind,
        "action": row.action,
        "status": row.status,
        "total": row.total,
        "done": num(done),
        "skipped": num(skipped),
        "failed": num(failed),
        "notStarted": num(not_started),
        "progress": num(progress),
        "createdBy": { "kind": row.principal_kind, "id": row.principal_id },
        "source": row.source,
        "startAt": row.start_at.map(iso_ms),
        "batch": match (row.batch_size, row.every_minutes) {
            (Some(size), Some(every)) => json!({ "size": size, "everyMinutes": every }),
            _ => Value::Null,
        },
        "createdAt": iso_ms(row.created_at),
        "finishedAt": row.finished_at.map(iso_ms),
        "waitingFor": waiting_of(row),
        "reasons": reasons_of(row, report),
    });
    if row.action_type() == "send" {
        for key in ["replied", "underWay"] {
            out[key] = report.and_then(|r| r.get(key)).filter(|r| !r.is_null()).cloned().unwrap_or(json!(0));
        }
    }
    out
}

fn is_own(row: &JobRow, tenant: &TenantContext) -> bool {
    let user = if row.principal_kind == "user" { Some(row.principal_id.clone()) } else { row.on_behalf_of.clone() };
    (row.principal_kind == tenant.principal.kind.as_str() && row.principal_id == tenant.principal.id) || (user.is_some() && user == acting_user(tenant))
}

fn place_params(place: &Place) -> [Param; 2] {
    [text(&place.sub_account_id), text(&place.account_id)]
}

fn with_place(place: &Place, more: impl IntoIterator<Item = Param>) -> Vec<Param> {
    place_params(place).into_iter().chain(more).collect()
}

async fn visible_job(ctx: &Ctx, place: &Place, id: &str, lock: bool) -> Result<JobRow, Error> {
    let db = db_of(ctx)?;
    if lock {
        db.query("SELECT 1 FROM bulk_jobs WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &with_place(place, [text(id)])).await?;
    }
    let found = one(db, &format!("{JOB} WHERE j.sub_account_id = $1 AND j.account_id = $2 AND j.id = $3 {GROUP}"), &with_place(place, [text(id)])).await?;
    let Some(row) = found.as_ref().map(JobRow::of) else { return Err(not_found().into()) };
    if !is_own(&row, &ctx.tenant) && !is_admin(ctx, place, None).await? {
        return Err(not_found().into());
    }
    Ok(row)
}

async fn report_of(ctx: &Ctx, row: &JobRow, messages: bool) -> Result<Option<Value>, Error> {
    if row.action_type() != "send" {
        return Ok(None);
    }
    let mut input = json!({ "jobId": row.id, "by": { "kind": row.principal_kind, "id": row.principal_id } });
    if messages {
        input["messages"] = json!(true);
    }
    Ok(ctx.tools().call("conversations.bulk.report", input).await?.into_result().ok())
}

fn log_job(ctx: &Ctx, before: Option<&JobRow>, after: &JobRow) {
    let value = |r: &JobRow| json!({ "id": r.id, "kind": r.kind, "action": r.action, "status": r.status, "total": r.total, "waitingFor": r.waiting_kind, "paused": r.paused_at.is_some() });
    let was = before.map(|b| (value(b), b.version));
    let now = value(after);
    changed(ctx, "bulk-job", &after.id, was.as_ref().map(|(v, version)| (v, *version)), (&now, after.version));
}

async fn wallet_waits(db: &Db, place: &Place) -> Result<bool, Error> {
    let found = one(db, "SELECT 1 FROM bulk_jobs WHERE sub_account_id = $1 AND account_id = $2 AND status = 'waiting' AND waiting_kind = 'wallet' LIMIT 1", &place_params(place)).await?;
    Ok(found.is_some())
}

fn needs_person(kind: SensitiveKind, message: String, count: Option<usize>, cost: Option<CostEstimate>, later: bool) -> Error {
    Error::NeedsPerson(NeedsPerson { kind, message, count: count.map(|n| n as u64), cost, later })
}

fn lacks(module: &str, action: RoleAction) -> Error {
    forbidden(format!("Your Role does not allow you to {}.", right_in_words(module, action.as_str())), None).into()
}

fn principal_of(kind: &str, id: &str, on_behalf_of: Option<&str>) -> Result<Principal, Error> {
    let Some(kind) = PrincipalKind::parse(kind) else { return Err(Error::other(format!("{kind} is not a principal kind"))) };
    Ok(Principal { kind, id: id.to_owned(), on_behalf_of: on_behalf_of.map(str::to_owned) })
}

fn sender_principal(sender: &Value) -> Result<Principal, Error> {
    principal_of(str_at(sender, "kind").unwrap_or_default(), str_at(sender, "id").unwrap_or_default(), str_at(sender, "onBehalfOf"))
}

fn checked_tool(tool: &Tool) -> CheckedTool {
    CheckedTool { name: tool.name.to_owned(), permission: Some(Right::from(tool.permission)), action_class: Some(tool.action_class), ..CheckedTool::default() }
}

async fn sender_refusal(records: &Records, account_id: &str, sub_account_id: &str, principal: Principal, tool_name: &str) -> Result<Option<String>, Error> {
    let Some(tool) = records.tool(tool_name) else { return Ok(Some(format!("{tool_name}, which it was scheduled with, does not exist."))) };
    let tenant = TenantContext::new(account_id, Some(sub_account_id.to_owned()), principal, 1);
    let mut request = PermissionRequest::new(tenant, Surface::Workflow, checked_tool(&tool));
    request.queued = true;
    Ok(match records.permissions().check(&request).await? {
        PermissionDecision::Deny { reason, .. } => Some(format!("whoever scheduled it may no longer send it. {reason}")),
        _ => None,
    })
}

fn without_grant_id(refused: &str) -> String {
    let after = refused.strip_prefix("Grant ").and_then(|rest| rest.find([' ', ',']).map(|at| &rest[at..]));
    after.map_or_else(|| refused.to_owned(), |after| format!("The Grant{after}"))
}

async fn starter_refusal(records: &Records, job: &JobRow) -> Result<Option<String>, Error> {
    let tenant = starter_of(job)?;
    let (module, action) = right_of(&job.kind, &job.action);
    let mut request = PermissionRequest::new(tenant.clone(), surface_of(&tenant), CheckedTool { permission: Some(Right { module, action }), ..spend_tool() });
    request.started_with = job.listed_as();
    request.queued = true;
    Ok(match records.permissions().check(&request).await? {
        PermissionDecision::Deny { reason, .. } => Some(reason),
        _ => None,
    })
}

async fn sender_refusal_in(ctx: &Ctx, records: &Records, sender: &Value) -> Result<Option<String>, Error> {
    let tool = str_at(sender, "tool").unwrap_or_default();
    if records.tool(tool).is_none() {
        return Ok(Some(format!("{tool}, which it was scheduled with, does not exist.")));
    }
    let decision = ctx
        .services
        .check_for(CheckFor { tool: Some(tool.to_owned()), principal: Some(sender_principal(sender)?), surface: Some(Surface::Workflow), queued: true, ..CheckFor::default() })
        .await?;
    Ok(match decision {
        CheckedFor::Refused { approval_required: false, reason } => Some(format!("whoever scheduled it may no longer send it. {reason}")),
        _ => None,
    })
}

fn surface_of(tenant: &TenantContext) -> Surface {
    match tenant.principal.kind {
        PrincipalKind::User | PrincipalKind::App => Surface::Rest,
        PrincipalKind::Workflow | PrincipalKind::WorkflowAiStep => Surface::Workflow,
        PrincipalKind::InAppAssistant | PrincipalKind::Routine => Surface::InAppAssistant,
        _ => Surface::Mcp,
    }
}

async fn preview(records: Arc<Records>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let with_ids = input.get("withIds") == Some(&Value::Bool(true));
    let allow_empty = input.get("allowEmpty").and_then(Value::as_bool) == Some(true);
    let kind = str_at(&input, "kind").unwrap_or_default();
    let (ids, count) = resolve(&ctx, &place, kind, input.get("selection").unwrap_or(&Value::Null), !with_ids, allow_empty).await?;
    if !with_ids {
        return Ok(json!({ "count": count }));
    }
    let mut out = json!({ "count": count, "recordIds": ids });
    if let Some(action) = input.get("action").filter(|action| action["type"] == "send") {
        out["cost"] = json!(send_cost(&records, &ctx, action, &ids).await?);
    }
    Ok(out)
}

async fn does_to_one(records: &Records, ctx: &Ctx, kind: &str, action: &Value, right: (String, RoleAction), started_with: Option<&String>) -> Result<(), Error> {
    let outer = ctx.via.last().filter(|outer| !is_kind_tool(outer)).and_then(|outer| records.tool(outer));
    let called = !outer.is_some_and(|outer| outer.includes("records.bulk.start"));
    let mut refused = String::new();
    for tool in one_record_tools(records, kind, action) {
        match ctx.services.check_for(CheckFor { tool: Some(tool), permission: Some(right.clone()), queued: true, called, started_with: started_with.cloned(), ..CheckFor::default() }).await? {
            CheckedFor::Refused { approval_required: false, reason } if refused.is_empty() => refused = reason,
            CheckedFor::Refused { approval_required: false, .. } => {}
            _ => return Ok(()),
        }
    }
    Err(forbidden(format!("A bulk job does only what its starter may do to one Record. {refused}"), None).setup_problem().into())
}

const KEPT_AHEAD: &str = "Kept: an appointment was still to come.";

async fn start(records: Arc<Records>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = records.now();
    let tenant = &ctx.tenant;
    let kind = str_at(&input, "kind").unwrap_or_default();
    let action = input.get("action").cloned().unwrap_or(Value::Null);
    let selection = input.get("selection").cloned().unwrap_or(Value::Null);
    let action_type = str_at(&action, "type").unwrap_or_default();
    let send = action_type == "send";
    let enrol = action_type == "enrol";
    let review = action_type == "review-request";
    let sender = input.get("sender").filter(|s| !s.is_null());
    if let Some(sender) = sender {
        if tenant.principal.kind != PrincipalKind::System {
            return Err(forbidden("Only the platform's own jobs say whom a bulk send goes out for.", None).into());
        }
        if !send && !review {
            return Err(invalid("sender", "Only a send or review requests go out for someone.").into());
        }
        if let Some(refused) = sender_refusal_in(&ctx, &records, sender).await? {
            return Err(forbidden(refused, None).into());
        }
    }
    let spec = resolve_kind(db, &place, kind).await?;
    let kind_tool = ctx.via.last().filter(|outer| is_kind_tool(outer)).cloned();
    let listed_as = Some(&ctx.listed_as).filter(|tool| *tool != "records.bulk.start" && !is_kind_tool(tool) && sender.is_none()).cloned();
    if send && kind != "contact" {
        return Err(invalid("kind", "Messages go to Contacts: choose Contacts to send to.").into());
    }
    if review && kind != "contact" {
        return Err(invalid("kind", "Review requests go to Contacts: choose Contacts to ask.").into());
    }
    if sender.is_none() {
        let (module, right) = right_of(&spec.module, &action);
        if (module != "contacts" || right != RoleAction::Edit) && !may_do_to_record(&ctx, &place, &module, right).await? {
            return Err(lacks(&module, right));
        }
        does_to_one(&records, &ctx, kind, &action, (module, right), listed_as.as_ref()).await?;
    }
    let selected = selection.get("ids").map(|ids| strings(Some(ids)));
    if selected.as_ref().is_some_and(Vec::is_empty) {
        return Err(invalid("selection", "No Records are selected.").into());
    }
    let kept_as_window = kept_window(input.get("window"), input.get("zones").and_then(Value::as_array), send)?;
    let start_at = str_at(&input, "startAt").map(|at| parse_instant_ms(at).unwrap_or(i64::MIN));
    if start_at.is_some_and(|at| at <= now) {
        return Err(invalid("startAt", "That time has already passed: choose a time in the future to start.").into());
    }
    if str_at(&action, "appointments") == Some("cancel") {
        if start_at.is_some() || !input["batch"].is_null() {
            return Err(invalid("action.appointments", "A delete set for later or in batches cannot cancel appointments: start it at once, or keep them.").into());
        }
        if selected.is_none() {
            return Err(invalid("action.appointments", "To cancel appointments, choose the Contacts by their ids, so that only those named are cancelled: records.bulk.preview with withIds lists them.").into());
        }
    }
    check_action(&ctx, &place, kind, &action).await?;
    let flow = if enrol { Some(enrol_check(&ctx, str_at(&action, "workflowId").unwrap_or_default()).await?) } else { None };
    let agent = ctx.not_by_a_person();
    let own_grant = send && sender.is_none() && agent && ctx.through_code.is_none() && ctx.grant_id.is_none();
    let ask = if (send || review || flow.as_ref().is_some_and(|(_, sends)| *sends) || destructive(&action)) && agent { Some(ask_hash(&input)) } else { None };
    let mut outer_input = input.clone();
    if let Some(map) = outer_input.as_object_mut() {
        map.remove("kind");
    }
    let (kept_tool, kept_input) = match &kind_tool {
        None => ("records.bulk.start".to_owned(), input.clone()),
        Some(outer) => (outer.clone(), outer_input),
    };
    let asked = match &ask {
        Some(ask) => asked_selection(db, &place, &ctx, &kept_tool, ask).await?,
        None => None,
    };
    let was_asked = asked.is_some();
    let ids = match asked {
        Some(ids) => ids,
        None => resolve(&ctx, &place, kind, &selection, false, false).await?.0,
    };
    let mut missing: Vec<String> = Vec::new();
    if let (false, Some(selected)) = (was_asked, &selected) {
        let mut seen: HashSet<&String> = ids.iter().collect();
        for id in selected {
            if seen.insert(id) {
                missing.push(id.clone());
            }
        }
    }
    let ahead = if action_type == "delete" { asked_ahead(&ctx, &place, &ids, "action.appointments", &action).await? } else { Vec::new() };
    let words = action_words(&action, ids.len(), &spec.word, &spec.words, flow.as_ref().map(|(name, _)| name.as_str()));
    let keep_ask = |ask: &str| keep_asked_selection(&ctx, &place, &kept_tool, &kept_input, ask, &ids, Some(&words));
    if destructive(&action) && ids.len() > AGENT_BULK_LIMIT && agent && !ctx.approved {
        if let (false, Some(ask)) = (was_asked, &ask) {
            keep_ask(ask);
        }
        return Err(needs_person(SensitiveKind::BulkDelete, format!("This changes {} Records, more than {AGENT_BULK_LIMIT}, so a person must approve it.", ids.len()), Some(ids.len()), None, false));
    }
    if enrol && agent && ids.len() > 1 && !ctx.approved {
        if let Some(ask) = &ask {
            if !was_asked {
                keep_ask(ask);
            }
            let name = flow.as_ref().map_or_else(|| "a workflow".to_owned(), |(name, _)| quote(&one_line(name)));
            return Err(needs_person(
                SensitiveKind::BulkSend,
                format!("Enrolling {} Records in {name}, which sends messages, is a bulk send, so a person must approve it.", ids.len()),
                Some(ids.len()),
                None,
                false,
            ));
        }
    }
    if send && !ctx.approved {
        if let (true, Some(ask), true) = (agent, &ask, ids.len() > AGENT_BULK_LIMIT) {
            if !was_asked {
                keep_ask(ask);
            }
            let cost = send_cost(&records, &ctx, &action, &ids).await?;
            return Err(needs_person(SensitiveKind::BulkSend, format!("This sends to {} Contacts, more than {AGENT_BULK_LIMIT}, so a person must approve it.", ids.len()), Some(ids.len()), cost, own_grant));
        }
        if tenant.principal.kind == PrincipalKind::App {
            return Err(needs_person(SensitiveKind::BulkSend, "An App sends to many Contacts only with its bulk send scope.".to_owned(), None, None, false));
        }
    }
    if review && !ctx.approved {
        if let (true, Some(ask), true) = (agent, &ask, ids.len() > AGENT_BULK_LIMIT) {
            if !was_asked {
                keep_ask(ask);
            }
            return Err(needs_person(SensitiveKind::BulkSend, format!("This asks {} Contacts for a review, more than {AGENT_BULK_LIMIT}, so a person must approve it.", ids.len()), Some(ids.len()), None, false));
        }
        if tenant.principal.kind == PrincipalKind::App {
            return Err(needs_person(SensitiveKind::BulkSend, "An App sends to many Contacts only with its bulk send scope.".to_owned(), None, None, false));
        }
    }
    if str_at(&action, "appointments") == Some("cancel") {
        cancel_ahead(&ctx, &ahead).await?;
    }
    let id = uuidv7();
    let starter = match sender {
        None => tenant.principal.clone(),
        Some(sender) => sender_principal(sender)?,
    };
    let batch_size = input.pointer("/batch/size").cloned().unwrap_or(Value::Null);
    let every_minutes = input.pointer("/batch/everyMinutes").cloned().unwrap_or(Value::Null);
    let spend_raise = match (&ctx.approval_id, own_grant && ctx.approved) {
        (Some(approval_id), true) => Param::json(&SpendRaise { approval_id: approval_id.clone(), before: 0 }.to_json()),
        _ => Param::Null,
    };
    db.query(
        "INSERT INTO bulk_jobs (sub_account_id, account_id, id, kind, action, status, total, batch_size, every_minutes, principal_kind, principal_id,
           on_behalf_of, permission_version, next_batch_at, start_at, batch_at, batch_left, waiting_kind, spend_approved, source, sender_tool, started_with, send_window, spend_raise, by_person)
         VALUES ($1, $2, $3, $4, $5::jsonb, $6, $7, $8, $9, $10, $11, $12, $13, $14, $14, $15, $16, $17, $18, $19, $20, $21, $22::jsonb, $23::jsonb, $24)",
        &with_place(
            &place,
            [
                text(&id),
                text(kind),
                Param::json(&action),
                text(if start_at.is_none() { "queued" } else { "scheduled" }),
                Param::from(ids.len() + missing.len()),
                Param::from(&batch_size),
                Param::from(&every_minutes),
                text(starter.kind.as_str()),
                text(&starter.id),
                Param::from(starter.on_behalf_of.clone()),
                Param::from(tenant.permission_version),
                Param::from(start_at.map(iso_ms)),
                text(iso_ms(start_at.unwrap_or(now))),
                Param::from(&batch_size),
                Param::from(start_at.map(|_| "schedule")),
                Param::from(agent && ctx.yes_of_a_person()),
                input.get("source").filter(|s| !s.is_null()).map_or(Param::Null, Param::json),
                Param::from(sender.and_then(|s| str_at(s, "tool"))),
                Param::from(kind_tool.or(listed_as)),
                kept_as_window.as_ref().map_or(Param::Null, Param::json),
                spend_raise,
                Param::from(ctx.approved_by_person),
            ],
        ),
    )
    .await?;
    db.query(
        "INSERT INTO bulk_job_items (sub_account_id, account_id, job_id, position, record_id)
         SELECT $1, $2, $3, x.n - 1, x.id FROM unnest($4::uuid[]) WITH ORDINALITY AS x(id, n)",
        &with_place(&place, [text(&id), Param::array(&ids)]),
    )
    .await?;
    if let Some(zones) = input.get("zones").and_then(Value::as_array).filter(|z| !z.is_empty()) {
        let mut record_ids = Vec::new();
        let mut zone_names = Vec::new();
        let mut ats = Vec::new();
        for group in zones {
            for record_id in strings(group.get("ids")) {
                record_ids.push(Value::String(record_id));
                zone_names.push(group.get("zone").cloned().unwrap_or(Value::Null));
                ats.push(group.get("at").cloned().unwrap_or(Value::Null));
            }
        }
        db.query(
            "UPDATE bulk_job_items i SET zone = z.zone, not_before = z.at
             FROM unnest($4::uuid[], $5::text[], $6::timestamptz[]) AS z(record_id, zone, at)
            WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.job_id = $3 AND i.record_id = z.record_id",
            &with_place(&place, [text(&id), Param::from_value(&Value::Array(record_ids)), Param::from_value(&Value::Array(zone_names)), Param::from_value(&Value::Array(ats))]),
        )
        .await?;
    }
    if str_at(&action, "appointments") == Some("keep") && !ahead.is_empty() {
        let kept: Vec<String> = ahead.iter().map(|a| a.record_id.clone()).collect();
        db.query(
            "UPDATE bulk_job_items SET outcome = 'skipped', reason = $5 WHERE sub_account_id = $1 AND account_id = $2 AND job_id = $3 AND record_id = ANY ($4::uuid[])",
            &with_place(&place, [text(&id), Param::array(&kept), text(KEPT_AHEAD)]),
        )
        .await?;
    }
    if !missing.is_empty() {
        db.query(
            "INSERT INTO bulk_job_items (sub_account_id, account_id, job_id, position, record_id, outcome, reason)
           SELECT $1, $2, $3, $5 + x.n - 1, x.id, 'skipped', $6 FROM unnest($4::uuid[]) WITH ORDINALITY AS x(id, n)",
            &with_place(&place, [text(&id), Param::array(&missing), Param::from(ids.len()), text("Not found, so it was skipped: it was deleted, or it is not one you can see.")]),
        )
        .await?;
    }
    let job = visible_job(&ctx, &place, &id, false).await?;
    log_job(&ctx, None, &job);
    records.wake();
    Ok(job_out(&job, None))
}

async fn status(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let found = rows(
        db_of(&ctx)?,
        "SELECT id, status, paused_at, finished_at, batch_size, every_minutes, send_window,
            status = 'finished' AND NOT EXISTS (SELECT 1 FROM bulk_job_items i WHERE i.sub_account_id = j.sub_account_id AND i.account_id = j.account_id AND i.job_id = j.id AND i.outcome = 'done') AS for_nobody
           FROM bulk_jobs j WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) ORDER BY id",
        &with_place(&place, [Param::array(&strings(input.get("ids")))]),
    )
    .await?;
    let jobs: Vec<Value> = found
        .iter()
        .map(|j| {
            let status = j.string("status");
            json!({
                "id": j.string("id"),
                "status": status,
                "paused": !j.value("paused_at").is_null() && is_open(&status),
                "finishedAt": j.ms("finished_at").map(iso_ms),
                "batch": match (j.i64("batch_size"), j.i64("every_minutes")) {
                    (Some(size), Some(every)) => json!({ "size": size, "everyMinutes": every }),
                    _ => Value::Null,
                },
                "zoned": j.value("send_window").get("zoned") == Some(&Value::Bool(true)),
                "forNobody": j.bool("for_nobody") == Some(true),
            })
        })
        .collect();
    Ok(json!({ "jobs": jobs }))
}

async fn sending(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let job = one(
        db_of(&ctx)?,
        "SELECT j.status, j.send_window, i.zone FROM bulk_jobs j
           LEFT JOIN bulk_job_items i ON i.sub_account_id = j.sub_account_id AND i.account_id = j.account_id AND i.job_id = j.id AND i.record_id = $4
          WHERE j.sub_account_id = $1 AND j.account_id = $2 AND j.id = $3 LIMIT 1",
        &with_place(&place, [text(str_at(&input, "jobId").unwrap_or_default()), text(str_at(&input, "recordId").unwrap_or_default())]),
    )
    .await?;
    let Some(job) = job else { return Ok(json!({ "status": null, "zone": null, "hours": null })) };
    let kept = Some(job.value("send_window")).filter(|v| !v.is_null());
    let own_zone = job.str("zone");
    let zone = kept.as_ref().map(|kept| match &own_zone {
        Some(own) if kept.get("zoned") == Some(&Value::Bool(true)) && is_time_zone(own) => json!(own),
        _ => kept.get("zone").cloned().unwrap_or(Value::Null),
    });
    let hours = kept
        .as_ref()
        .and_then(|kept| kept.get("window"))
        .filter(|w| !w.is_null())
        .map(|w| json!({ "opens": w.get("opens").cloned().unwrap_or(Value::Null), "closes": w.get("closes").cloned().unwrap_or(Value::Null), "days": w.get("days").cloned().unwrap_or(Value::Null) }));
    Ok(json!({ "status": job.string("status"), "zone": zone, "hours": hours }))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let results = input.get("results") == Some(&Value::Bool(true));
    let job = visible_job(&ctx, &place, str_at(&input, "id").unwrap_or_default(), false).await?;
    let report = report_of(&ctx, &job, results).await?;
    if !results {
        return Ok(job_out(&job, report.as_ref()));
    }
    let items = rows(
        db_of(&ctx)?,
        "SELECT record_id, outcome, reason, message_id FROM bulk_job_items WHERE sub_account_id = $1 AND account_id = $2 AND job_id = $3 ORDER BY position",
        &with_place(&place, [text(&job.id)]),
    )
    .await?;
    let mut messages: HashMap<String, Value> = HashMap::new();
    for message in report.as_ref().and_then(|r| r.get("messages")).and_then(Value::as_array).into_iter().flatten() {
        messages.insert(js_text(message.get("id")), message.clone());
    }
    let hidden = unseen_ids(&ctx, &place, &items.iter().map(|r| r.string("record_id")).collect::<Vec<_>>()).await?;
    let results: Vec<Value> = items
        .iter()
        .filter(|r| !hidden.contains(&r.string("record_id")))
        .map(|r| {
            let message = r.str("message_id").and_then(|id| messages.get(&id));
            match message {
                Some(message) => json!({
                    "recordId": r.string("record_id"),
                    "outcome": message.get("outcome").cloned().unwrap_or(Value::Null),
                    "reason": message.get("reason").filter(|why| !why.is_null()).cloned().or_else(|| r.str("reason").map(Value::from)),
                }),
                None => json!({ "recordId": r.string("record_id"), "outcome": r.string("outcome"), "reason": r.str("reason") }),
            }
        })
        .collect();
    let mut out = job_out(&job, report.as_ref());
    out["results"] = json!(results);
    out["entryIds"] = json!(entries_of(db_of(&ctx)?, &place, &job.id).await?);
    Ok(out)
}

async fn entries_of(db: &Db, place: &Place, job_id: &str) -> Result<Vec<String>, Error> {
    let found = rows(
        db,
        "SELECT e.id FROM activity_log_lines w JOIN activity_log e ON e.account_id = w.account_id AND e.id = w.entry_id
          WHERE w.sub_account_id = $1 AND w.account_id = $2 AND w.record_kind = $4 AND w.record_id = $3 AND e.action_class = 'reversible'
            AND EXISTS (SELECT 1 FROM activity_log_lines l WHERE l.account_id = w.account_id AND l.entry_id = w.entry_id AND l.record_kind <> w.record_kind)
          ORDER BY e.at DESC, e.id DESC",
        &with_place(place, [text(job_id), text(WORK_REFERENCE)]),
    )
    .await?;
    Ok(found.iter().map(|row| row.string("id")).collect())
}

const MINE: &str = "($3 OR (j.principal_kind = $5 AND j.principal_id = $6) OR (j.principal_kind = 'user' AND j.principal_id = $4) OR (j.principal_kind <> 'user' AND j.on_behalf_of = $4))";

fn mine(ctx: &Ctx, place: &Place, admin: bool) -> Vec<Param> {
    let me = &ctx.tenant.principal;
    with_place(place, [Param::from(admin), text(acting_user(&ctx.tenant).unwrap_or_default()), text(me.kind.as_str()), text(&me.id)])
}

async fn list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let admin = is_admin(&ctx, &place, None).await?;
    let found = rows(
        db_of(&ctx)?,
        &format!(
            "{JOB} WHERE j.sub_account_id = $1 AND j.account_id = $2
           AND {MINE}
         {GROUP} ORDER BY j.created_at DESC LIMIT 200"
        ),
        &mine(&ctx, &place, admin),
    )
    .await?;
    let mut jobs = Vec::new();
    for row in found.iter().map(JobRow::of) {
        let report = report_of(&ctx, &row, false).await?;
        jobs.push(job_out(&row, report.as_ref()));
    }
    Ok(json!({ "jobs": jobs }))
}

async fn cancel(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = str_at(&input, "id").unwrap_or_default();
    let before = visible_job(&ctx, &place, id, true).await?;
    let mut stopped = Some(0.0);
    if matches!(before.action_type(), "send" | "review-request") && before.status != "cancelled" {
        let result = ctx.tools().call("conversations.bulk.cancel", json!({ "jobId": before.id, "by": { "kind": before.principal_kind, "id": before.principal_id } })).await?;
        match result {
            CallResult::Err(error) if error.code != ErrorCode::UnknownTool => return Err(Error::Tool(error)),
            CallResult::Err(_) => {}
            CallResult::Ok { data, .. } => stopped = data.get("cancelled").and_then(Value::as_f64),
        }
    }
    if !is_open(&before.status) && stopped == Some(0.0) {
        let report = report_of(&ctx, &before, false).await?;
        return Ok(kept(&ctx, job_out(&before, report.as_ref())));
    }
    db.query(
        "UPDATE bulk_jobs SET status = 'cancelled', next_batch_at = NULL, waiting_kind = NULL, waiting_detail = NULL, finished_at = now(), version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &with_place(&place, [text(&before.id)]),
    )
    .await?;
    let after = visible_job(&ctx, &place, id, false).await?;
    log_job(&ctx, Some(&before), &after);
    for event in followed_so_far(db, &place, &before.id, &[], true).await? {
        ctx.activity.event(event);
    }
    if before.waiting_kind.as_deref() == Some("wallet") && !wallet_waits(db, &place).await? {
        ctx.activity.event(BusinessEventInput::new("records.bulk.cancelled", object(json!({ "jobId": before.id, "attentionResolved": WALLET_ATTENTION }))));
    }
    let report = report_of(&ctx, &after, false).await?;
    Ok(job_out(&after, report.as_ref()))
}

async fn pause(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = str_at(&input, "id").unwrap_or_default();
    let before = visible_job(&ctx, &place, id, true).await?;
    if before.paused_at.is_some() {
        let report = report_of(&ctx, &before, false).await?;
        return Ok(kept(&ctx, job_out(&before, report.as_ref())));
    }
    if !is_open(&before.status) {
        return Err(invalid("id", format!("This bulk job {}; there is nothing left to pause.", if before.status == "cancelled" { "was cancelled" } else { "finished" })).into());
    }
    db.query("UPDATE bulk_jobs SET paused_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &with_place(&place, [text(&before.id)])).await?;
    let after = visible_job(&ctx, &place, id, false).await?;
    log_job(&ctx, Some(&before), &after);
    let report = report_of(&ctx, &after, false).await?;
    Ok(job_out(&after, report.as_ref()))
}

async fn resume(records: Arc<Records>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = str_at(&input, "id");
    let waiting: Vec<JobRow> = match id {
        Some(id) => vec![visible_job(&ctx, &place, id, true).await?],
        None => {
            let admin = is_admin(&ctx, &place, None).await?;
            rows(
                db,
                &format!(
                    "{JOB_ALONE} WHERE j.sub_account_id = $1 AND j.account_id = $2 AND j.status = 'waiting' AND j.waiting_kind IN ('wallet', 'cap')
             AND {MINE}
           ORDER BY j.id FOR UPDATE"
                ),
                &mine(&ctx, &place, admin),
            )
            .await?
            .iter()
            .map(JobRow::of)
            .collect()
        }
    };
    let paused: Vec<&JobRow> = if id.is_none() { Vec::new() } else { waiting.iter().filter(|j| j.paused_at.is_some() && is_open(&j.status)).collect() };
    if !paused.is_empty() && ctx.not_by_a_person() && !ctx.approved {
        let total = paused.first().map_or(0, |j| j.total);
        return Err(needs_person(
            SensitiveKind::BulkSend,
            format!("Resuming a paused bulk job of {total} Records sets it going again, so a person must approve it."),
            paused.first().map(|j| j.total as usize),
            None,
            false,
        ));
    }
    if !paused.is_empty() {
        let ids: Vec<String> = paused.iter().map(|j| j.id.clone()).collect();
        db.query("UPDATE bulk_jobs SET paused_at = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])", &with_place(&place, [Param::array(&ids)])).await?;
    }
    let short: Vec<&JobRow> = waiting.iter().filter(|j| j.status == "waiting" && matches!(j.waiting_kind.as_deref(), Some("wallet" | "cap"))).collect();
    let stale_before = records.now() - STALE_DAYS * DAY_MS;
    let stale: Vec<&JobRow> = if id.is_none() { short.iter().copied().filter(|j| j.held_at.or(j.batch_at).or(j.start_at).unwrap_or(j.created_at) < stale_before).collect() } else { Vec::new() };
    let is_stale = |j: &JobRow| stale.iter().any(|s| std::ptr::eq(*s, j));
    let stopped: Vec<&JobRow> = short.iter().copied().filter(|j| !is_stale(j)).collect();
    let skipped = stale.len();
    if stopped.is_empty() {
        if paused.is_empty() {
            let jobs: Vec<Value> = waiting.iter().filter(|j| !is_stale(j)).map(|j| job_out(j, None)).collect();
            return Ok(kept(&ctx, json!({ "jobs": jobs, "skipped": skipped })));
        }
        let mut jobs = Vec::new();
        for before in &paused {
            let after = visible_job(&ctx, &place, &before.id, false).await?;
            log_job(&ctx, Some(before), &after);
            let report = report_of(&ctx, &after, false).await?;
            jobs.push(job_out(&after, report.as_ref()));
        }
        records.wake();
        return Ok(json!({ "jobs": jobs, "skipped": skipped }));
    }
    let ids: Vec<String> = stopped.iter().map(|j| j.id.clone()).collect();
    db.query(
        "UPDATE bulk_jobs SET status = 'running', next_batch_at = NULL, waiting_kind = NULL, waiting_detail = NULL, version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])",
        &with_place(&place, [Param::array(&ids)]),
    )
    .await?;
    let mut jobs = Vec::new();
    for before in &stopped {
        let after = visible_job(&ctx, &place, &before.id, false).await?;
        log_job(&ctx, Some(before), &after);
        let report = report_of(&ctx, &after, false).await?;
        jobs.push(job_out(&after, report.as_ref()));
    }
    if !wallet_waits(db, &place).await? {
        ctx.activity.event(BusinessEventInput::new("records.bulk.resumed", object(json!({ "jobIds": ids, "attentionResolved": WALLET_ATTENTION }))));
    }
    records.wake();
    Ok(json!({ "jobs": jobs, "skipped": skipped }))
}

pub fn tools(records: &Arc<Records>) -> Vec<Tool> {
    let started = records.clone();
    let resumed = records.clone();
    let previewed = records.clone();
    let preview = record_tool(Tool {
        name: "records.bulk.preview",
        title: "Preview a bulk action",
        description: "How many Records a bulk action would touch: those chosen, all matching a filter, or all in a smart list, that the caller may see. With withIds, also which ones, so a preview (the assistant's card) can act on exactly those, and what a send to them costs at most. selection is exactly one of {\"ids\":[\"<record id>\"]}, {\"filter\":{\"field\":\"tags\",\"op\":\"is\",\"value\":\"vip\"}} (one condition as the list tools take it, or {\"all\":[...]} / {\"any\":[...]} of them) or {\"smartListId\":\"<smart list id>\"}. action, when given, is what records.bulk.start would do, such as {\"type\":\"tags.add\",\"tags\":[\"invited\"]}.",
        input: z::object([
            ("kind", RECORD_KIND.clone().default("contact")),
            ("selection", json_param(selection())),
            ("action", json_param(bulk_action()).optional()),
            ("withIds", z::query_boolean().optional()),
            ("allowEmpty", z::query_boolean().optional().describe("Return zero when a valid selection has no matches.")),
        ]),
        output: z::object([("count", z::number().int()), ("recordIds", z::array(z::uuid()).optional()), ("cost", z::object([("amountMicros", z::int()), ("currency", z::string()), ("description", z::string())]).nullable().optional())]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        examples: vec![json!({ "kind": "contact", "selection": { "filter": { "field": "tags", "op": "is", "value": "vip" } }, "action": { "type": "tags.add", "tags": ["webinar"] } })],
        handler: handler(move |input, ctx| preview(previewed.clone(), input, ctx)),
        ..Tool::default()
    });
    let start = record_tool(Tool {
        name: "records.bulk.start",
        title: "Start a bulk action",
        description: "Tags, untags, sets one field on, deletes, enrols in a workflow, sends one SMS or email to, or asks for a review (review-request; with a batch of N every 1440 minutes, N a day) many Records (chosen, matching a filter, or a smart list) in a background job, all at once, in batches, or from a set time (startAt). The selection is fixed when it starts. A send fills merge fields such as {{contact.first_name|there}} from each Contact (merge-fields.list offers them; merge-fields.check names any nothing knows, which go out empty or as their fallback); in a workflow, {{record.…}}, {{trigger.…}} and {{steps.…}} are the run's own, the same for everyone. It checks consent for each one as its message goes; it reserves the Wallet a little at a time and waits, saying why, when the Wallet, a spending cap or a Grant cap stops it. selection is exactly one of {\"ids\":[\"<record id>\"]}, {\"filter\":{\"field\":\"tags\",\"op\":\"is\",\"value\":\"vip\"}} or {\"smartListId\":\"<smart list id>\"}; action is one of {\"type\":\"tags.add\",\"tags\":[\"invited\"]}, {\"type\":\"tags.remove\",\"tags\":[...]}, {\"type\":\"update\",\"field\":\"<field key>\",\"value\":...}, {\"type\":\"delete\"} (Contacts with coming appointments are refused, naming them, until its appointments says what happens to them), {\"type\":\"enrol\",\"workflowId\":\"<id>\"}, {\"type\":\"send\",\"channel\":\"sms\"|\"email\",\"body\":\"...\"} or {\"type\":\"review-request\",...}. Follow it with records.bulk.get, which with results=true names the Activity log entries that undo it. Sends cannot be undone. For agents, a send to more than 20 Contacts needs a person's approval, which fixes its recipients. A caller with a list of tools also needs the one that does the same to one Record, such as contacts.delete. For Opportunities, use opportunities.bulk.start.",
        input: z::object(
            std::iter::once(("kind", RECORD_KIND.clone().default("contact")))
                .chain(kind_bulk_input())
                .chain([
                    ("source", z::object([("module", z::string().regex("^[a-z-]+$", None)), ("id", ID.clone())]).optional()),
                    ("sender", sender_schema().optional()),
                ]),
        ),
        output: bulk_job(),
        tables: vec!["bulk_jobs", "bulk_job_items", "asked_selections"],
        action_class: ActionClass::Compensatable,
        takes_away: TakesAway::when(|input| input["action"]["type"] == "delete"),
        calls: Some(Calls::Only(vec!["calendars.bookings.cancel", "payments.payments.get"])),
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        sensitive: Some(Sensitivity {
            kind: SensitiveKind::BulkDelete,
            applies_to: Some(Arc::new(|input: &Value| {
                let action = input.get("action").unwrap_or(&Value::Null);
                destructive(action) && input.pointer("/selection/ids").and_then(Value::as_array).is_some_and(|ids| ids.len() > AGENT_BULK_LIMIT)
            })),
            agents_only: false,
            agents_at_run_time: true,
        }),
        examples: vec![json!({ "kind": "contact", "selection": { "ids": [EXAMPLE_ID] }, "action": { "type": "tags.add", "tags": ["webinar"] } })],
        handler: handler(move |input, ctx| start(started.clone(), input, ctx)),
        ..Tool::default()
    });
    let status = record_tool(Tool {
        name: "records.bulk.status",
        title: "Read whether bulk jobs still have work to do",
        description: "For a module that started bulk jobs (an email Campaign's sends), inside its own read of what is still to go or how the Campaign stands: each job's status alone (scheduled, queued, running, waiting, finished or cancelled), whoever started it. Whether it was done for nobody comes with it. It names no Record and no count, and is never called on its own; a job that is not in the Sub-account is left out.",
        input: z::object([("ids", z::array(ID.clone()).min(1).max(1000))]),
        output: z::object([(
            "jobs",
            z::array(z::object([
                ("id", ID.clone()),
                ("status", status_enum()),
                ("paused", z::boolean().describe("A person paused it, and it has more to do.")),
                ("finishedAt", z::datetime().nullable()),
                ("batch", z::object([("size", z::number().int()), ("everyMinutes", z::number().int())]).nullable().describe("The batches it goes in; null: all at once.")),
                ("zoned", z::boolean().describe("It goes in each recipient's own time zone.")),
                ("forNobody", z::boolean().describe("It ended and was done for none of its Records.")),
            ])),
        )]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        nested_in: Some(vec![
            "email-campaigns.usage.find",
            "email-campaigns.get",
            "email-campaigns.update",
            "email-campaigns.ab-test.set",
            "email-campaigns.schedule",
            "campaigns.reschedule",
            "campaigns.approval.request",
            "campaigns.review-links.create",
            "email-campaigns.cancel",
            "email-campaigns.delete",
            "email-campaigns.list",
            "email-campaigns.pause",
            "email-campaigns.resume",
            "email-campaigns.resend",
            "email-campaigns.ab-test.decide",
            "campaigns.list",
            "campaigns.get",
        ]),
        examples: vec![json!({ "ids": [EXAMPLE_ID] })],
        handler: handler(status),
        ..Tool::default()
    });
    let sending = record_tool(Tool {
        name: "records.bulk.sending",
        title: "Read when a bulk send's message may go",
        description: "For a bulk send's own messages only (a text moved to a later day, an email as it leaves): whether its job still sends (its status, null for none here) and the weekdays (0 Sunday to 6 Saturday) and hours it sends in, with the zone they are read in for this recipient (theirs when the send goes in each recipient's zone, else its window's); hours null when it sends at any time, zone null when it names none. It names no Record and no count.",
        input: z::object([("jobId", ID.clone()), ("recordId", ID.clone())]),
        output: z::object([
            ("status", status_enum().nullable()),
            ("zone", z::string().nullable()),
            ("hours", z::object([("opens", z::string()), ("closes", z::string()), ("days", z::array(z::number().int().min(0).max(6)))]).nullable()),
        ]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        nested_in: Some(vec!["conversations.send", "conversations.messages.retry", "conversations.dispatch.prepare", "email.dispatch.prepare"]),
        examples: vec![json!({ "jobId": EXAMPLE_ID, "recordId": EXAMPLE_ID })],
        handler: handler(sending),
        ..Tool::default()
    });
    let get = record_tool(Tool {
        name: "records.bulk.get",
        title: "Read a bulk job",
        description: "A bulk job's progress, and with results=true what happened to each Record your Role shows. A send counts its messages as they stand now: sent, skipped (with the consent or other reason), failed (with the provider's or carrier's reason, even one reported later) and replied. results=true also names the job's own Activity log entries that can be undone (entryIds, newest first): undo each, in that order, with activity-log.undo to take the whole job back.",
        input: z::object([("id", ID.clone()), ("results", z::boolean().optional())]),
        output: bulk_job().extend([("results", z::array(bulk_result()).optional()), ("entryIds", z::array(z::guid()).optional())]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        examples: vec![json!({ "id": EXAMPLE_ID, "results": true })],
        handler: handler(get),
        ..Tool::default()
    });
    let list = record_tool(Tool {
        name: "records.bulk.list",
        title: "List bulk jobs",
        description: "The caller's bulk jobs, newest first; an Admin sees everyone's.",
        input: z::object([]),
        output: z::object([("jobs", z::array(bulk_job()))]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: Permission { module: "contacts", action: RoleAction::View },
        examples: vec![json!({})],
        handler: handler(list),
        ..Tool::default()
    });
    let cancel = record_tool(Tool {
        name: "records.bulk.cancel",
        title: "Cancel a bulk job",
        description: "Stops a bulk job between batches, or a scheduled one before it starts. Records already changed keep the change and messages already sent stay sent; the rest stay untouched and are listed as not started.",
        input: z::object([("id", ID.clone())]),
        output: bulk_job(),
        tables: vec!["bulk_jobs"],
        action_class: ActionClass::Compensatable,
        takes_away: TakesAway::Yes,
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(cancel),
        ..Tool::default()
    });
    let pause = record_tool(Tool {
        name: "records.bulk.pause",
        title: "Pause a bulk job",
        description: "Pauses a bulk job that has more to do (scheduled, in batches, running or waiting): no further round of it runs until records.bulk.resume, whatever it waited on. A round already handing its messages over (a few hundred at most) finishes; messages already queued go. Only its starter or an Admin may pause it.",
        input: z::object([("id", ID.clone())]),
        output: bulk_job(),
        tables: vec!["bulk_jobs"],
        action_class: ActionClass::Compensatable,
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(pause),
        ..Tool::default()
    });
    let resume = record_tool(Tool {
        name: "records.bulk.resume",
        title: "Resume a paused bulk job, or bulk sends waiting for money",
        sensitive: Some(Sensitivity { kind: SensitiveKind::BulkSend, applies_to: None, agents_only: true, agents_at_run_time: true }),
        description: "Carries on a bulk job a person paused (by its id), or a bulk send that stopped because the Wallet or a spending cap could not cover its next message, from the first Contact not yet sent to; without an id, every send here waiting for money that you may see, but those that last went more than 3 days ago, which stay waiting (skipped counts them): resume one by its id if it should still go, or cancel it. Top up the Wallet first: one that still cannot cover a message stops again. Nobody gets a message twice.",
        input: z::object([("id", ID.clone().optional())]),
        output: z::object([("jobs", z::array(bulk_job())), ("skipped", z::number().int().describe("Sends waiting for money left as they are: they last went more than 3 days ago."))]),
        tables: vec!["bulk_jobs"],
        action_class: ActionClass::Compensatable,
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        examples: vec![json!({}), json!({ "id": EXAMPLE_ID })],
        handler: handler(move |input, ctx| resume(resumed.clone(), input, ctx)),
        ..Tool::default()
    });
    vec![preview, start, get, status, sending, list, cancel, pause, resume]
}

async fn followed_so_far(db: &Db, place: &Place, job_id: &str, lines: &[ChangeLine], ends: bool) -> Result<Vec<BusinessEventInput>, Error> {
    let mut tally = FollowTally::default();
    tally_follow_ons(&mut tally, lines);
    if tally.is_empty() && !ends {
        return Ok(Vec::new());
    }
    let row = one(db, "SELECT followed FROM bulk_jobs WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &with_place(place, [text(job_id)])).await?;
    let earlier: Vec<(String, Value)> = row.map(|r| r.value("followed")).and_then(|v| v.as_object().cloned()).map(|m| m.into_iter().collect()).unwrap_or_default();
    if tally.is_empty() && earlier.is_empty() {
        return Ok(Vec::new());
    }
    for (user_id, kinds) in earlier {
        let mine = tally.entry(user_id).or_default();
        for (kind, n) in kinds.as_object().into_iter().flatten() {
            *mine.entry(kind.clone()).or_insert(0) += n.as_f64().map_or(0, |n| n as i64);
        }
    }
    let saved = if ends { json!({}) } else { json!(tally.iter().map(|(user_id, kinds)| (user_id.clone(), json!(kinds.iter().map(|(k, n)| (k.clone(), json!(n))).collect::<Map<String, Value>>()))).collect::<Map<String, Value>>()) };
    db.query("UPDATE bulk_jobs SET followed = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &with_place(place, [text(job_id), Param::json(&saved)])).await?;
    Ok(if ends { follow_summaries(&tally) } else { Vec::new() })
}

const READY_JOB: &str = "j.status IN ('scheduled', 'queued', 'running', 'waiting') AND j.waiting_kind IS DISTINCT FROM 'wallet' AND j.paused_at IS NULL
         AND (j.next_batch_at IS NULL OR j.next_batch_at <= $1)";
const ENDED_RAISE: &str = "j.spend_raise IS NOT NULL AND j.status IN ('finished', 'cancelled')";

static RUNNING: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

fn report(error: &Error) {
    madops_base::front::log::report_error("records.bulk", &error.to_string());
}

fn is_tenant_access(error: &Error) -> bool {
    matches!(error, Error::Db(error) if error.is_tenant_access())
}

fn is_agent(principal_kind: &str) -> bool {
    PrincipalKind::parse(principal_kind).is_some_and(is_internal_agent)
}

async fn scanner(records: &Records) -> Result<Db, Error> {
    Ok(Database::borrow(&records.platform().database.migrator).await?)
}

pub async fn run(records: &Arc<Records>) -> Result<(), Error> {
    let Ok(_running) = RUNNING.try_lock() else { return Ok(()) };
    if let Err(error) = run_loop(records, None).await {
        report(&error);
    }
    Ok(())
}

pub async fn drain(records: &Arc<Records>) -> Result<(), Error> {
    drop(RUNNING.lock().await);
    run_loop(records, Some(Instant::now() + Duration::from_millis(DRAIN_MS))).await
}

async fn due(records: &Records, skip: &[String]) -> Result<Vec<JobRow>, Error> {
    let db = scanner(records).await?;
    let found = rows(
        &db,
        &format!(
            "{JOB_ALONE} WHERE {READY_JOB} AND NOT (j.id = ANY ($2::uuid[]))
       ORDER BY row_number() OVER (PARTITION BY j.sub_account_id ORDER BY j.created_at), j.created_at LIMIT 20"
        ),
        &[text(iso_ms(records.now())), Param::array(skip)],
    )
    .await?;
    Ok(found.iter().map(JobRow::of).collect())
}

async fn has_work(records: &Arc<Records>) -> Result<bool, Error> {
    let work = {
        let db = scanner(records).await?;
        one(
            &db,
            &format!(
                "SELECT EXISTS (SELECT FROM bulk_jobs j WHERE {ENDED_RAISE}) AS raises,
                EXISTS (SELECT FROM bulk_jobs j WHERE {READY_JOB}) AS ready"
            ),
            &[text(iso_ms(records.now()))],
        )
        .await?
    };
    if work.as_ref().and_then(|w| w.bool("raises")) == Some(true) {
        settle_ended_raises(records).await?;
        return Ok(true);
    }
    Ok(work.as_ref().and_then(|w| w.bool("ready")) == Some(true))
}

async fn run_loop(records: &Arc<Records>, until: Option<Instant>) -> Result<(), Error> {
    #[cfg(feature = "harness")]
    if records.bulk_stopped.get() == Some(&true) {
        return Ok(());
    }
    let mut skip: Vec<String> = Vec::new();
    match has_work(records).await {
        Ok(false) => return Ok(()),
        Ok(true) => {}
        Err(error) => report(&error),
    }
    loop {
        if until.is_some_and(|until| Instant::now() >= until) {
            return Ok(());
        }
        let mut jobs = due(records, &skip).await?;
        jobs.sort_by_key(|job| job.total);
        if jobs.is_empty() {
            return Ok(());
        }
        for job in jobs {
            let moved = match job.action_type() {
                "send" | "enrol" | "review-request" => round(records, &job).await,
                _ => run_batch(records, &job).await,
            };
            match moved {
                Ok(true) => {}
                Ok(false) => skip.push(job.id.clone()),
                Err(error) if is_tenant_access(&error) => settle(records, &job, "The User who started this job can no longer work in this Sub-account.").await?,
                Err(error) => {
                    skip.push(job.id.clone());
                    report(&error);
                }
            }
        }
    }
}

async fn round(records: &Arc<Records>, scanned: &JobRow) -> Result<bool, Error> {
    let client = scanner(records).await?;
    let locked = one(&client, "SELECT pg_try_advisory_lock(hashtextextended($1, 7041)) AS ok", &[text(&scanned.id)]).await?;
    if locked.and_then(|row| row.bool("ok")) != Some(true) {
        return Ok(false);
    }
    let out = async {
        let refused = match &scanned.sender_tool {
            Some(tool) => {
                let principal = principal_of(&scanned.principal_kind, &scanned.principal_id, scanned.on_behalf_of.as_deref())?;
                sender_refusal(records, &scanned.account_id, &scanned.sub_account_id, principal, tool).await?
            }
            None if scanned.principal_kind == PrincipalKind::Workflow.as_str() => starter_refusal(records, scanned).await?,
            None => None,
        };
        if let Some(refused) = refused {
            settle(records, scanned, &format!("Stopped: {}", without_grant_id(&refused))).await?;
            return Ok(true);
        }
        if scanned.action_type() == "send" { send_locked(records, &client, scanned).await } else { call_locked(records, &client, scanned).await }
    }
    .await;
    let broken = client.query("SELECT pg_advisory_unlock(hashtextextended($1, 7041))", &[text(&scanned.id)]).await.is_err();
    client.release(broken).await;
    out
}

async fn settle_raise(records: &Records, tx: &Db, tenant: &TenantContext, job: &JobRow, raise: &SpendRaise) -> Result<(), Error> {
    let place = job.place();
    tx.batch("SAVEPOINT bulk_raise_settled").await?;
    let settled = async {
        let counted_micros = 0.max(counted_on_grant(tx, &place, &job.id).await? - raise.before);
        if let Some(spends) = records.permissions().spends() {
            spends.settle_raise(tenant, tx, &tenant.principal.id, &raise.approval_id, counted_micros).await?;
        }
        tx.query("UPDATE bulk_jobs SET spend_raise = NULL WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &with_place(&place, [text(&job.id)])).await?;
        tx.batch("RELEASE SAVEPOINT bulk_raise_settled").await?;
        Ok::<(), Error>(())
    }
    .await;
    if let Err(error) = settled {
        let _ = tx.batch("ROLLBACK TO SAVEPOINT bulk_raise_settled").await;
        report(&error);
    }
    Ok(())
}

async fn settle_ended_raises(records: &Arc<Records>) -> Result<(), Error> {
    let ended: Vec<JobRow> = {
        let db = scanner(records).await?;
        rows(&db, &format!("{JOB_ALONE} WHERE {ENDED_RAISE} ORDER BY j.created_at LIMIT 20"), &[]).await?.iter().map(JobRow::of).collect()
    };
    for job in &ended {
        let Some(raise) = &job.spend_raise else { continue };
        let tenant = match starter_of(job) {
            Ok(tenant) => tenant,
            Err(error) => {
                report(&error);
                continue;
            }
        };
        let settled = {
            let tenant = &tenant;
            records.platform().database.with_tenant(tenant, &TxOptions::default(), |tx| async move { settle_raise(records, &tx, tenant, job, raise).await }).await
        };
        match settled {
            Ok(()) => {}
            Err(error) if is_tenant_access(&error) => settle_raise_away(records, &tenant, job, raise).await,
            Err(error) => report(&error),
        }
    }
    Ok(())
}

async fn settle_raise_away(records: &Records, starter: &TenantContext, job: &JobRow, raise: &SpendRaise) {
    let place = job.place();
    let spends = records.permissions().spends();
    let settled = async {
        let counted = {
            let reader = scanner(records).await?;
            counted_on_grant(&reader, &place, &job.id).await?
        };
        let counted_micros = 0.max(counted - raise.before);
        let at_account = TenantContext { sub_account_id: None, ..starter.clone() };
        let held = {
            let (at, spends) = (&at_account, &spends);
            records
                .platform()
                .database
                .with_tenant(at, &TxOptions::default(), |tx| async move {
                    if let Some(spends) = spends {
                        spends.settle_raise(at, &tx, &starter.principal.id, &raise.approval_id, counted_micros).await?;
                    }
                    Ok(())
                })
                .await
        };
        if let Err(error) = held {
            if !is_tenant_access(&error) {
                return Err(error);
            }
            if let Some(spends) = &spends {
                spends.settle_raise_ended(&job.account_id, &starter.principal.id, &raise.approval_id, counted_micros).await?;
            }
        }
        Ok::<(), Error>(())
    }
    .await;
    if let Err(error) = settled {
        report(&error);
        return;
    }
    let cleared = async {
        let db = scanner(records).await?;
        db.query("UPDATE bulk_jobs SET spend_raise = NULL WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &with_place(&place, [text(&job.id)])).await?;
        Ok::<(), Error>(())
    }
    .await;
    if let Err(error) = cleared {
        report(&error);
    }
}

fn starter_of(job: &JobRow) -> Result<TenantContext, Error> {
    let principal = principal_of(&job.principal_kind, &job.principal_id, job.on_behalf_of.as_deref())?;
    Ok(TenantContext::new(&job.account_id, Some(job.sub_account_id.clone()), principal, RIGHTS_NOW))
}

#[derive(Clone, Debug)]
struct Item {
    position: i64,
    record_id: String,
}

impl Item {
    fn of(row: &Row) -> Self {
        Self { position: row.i64("position").unwrap_or(0), record_id: row.string("record_id") }
    }
}

async fn live_of(tx: &Db, place: &Place, items: &[Item]) -> Result<HashMap<String, bool>, Error> {
    let ids: Vec<String> = items.iter().map(|i| i.record_id.clone()).collect();
    let found = rows(tx, "SELECT id, deleted_at FROM records WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])", &with_place(place, [Param::array(&ids)])).await?;
    Ok(found.iter().map(|r| (r.string("id"), r.value("deleted_at").is_null())).collect())
}

async fn fresh_job(reader: &Db, scanned: &JobRow) -> Result<Option<JobRow>, Error> {
    let fresh = rows(reader, &format!("{JOB_ALONE} WHERE j.sub_account_id = $1 AND j.account_id = $2 AND j.id = $3"), &with_place(&scanned.place(), [text(&scanned.id)])).await?;
    Ok(fresh.first().map(JobRow::of))
}

#[derive(Clone, Debug)]
struct Outcome {
    position: i64,
    record_id: String,
    outcome: &'static str,
    reason: Option<String>,
    message_id: Option<String>,
}

impl Outcome {
    fn skipped(item: &Item, reason: String) -> Self {
        Self { position: item.position, record_id: item.record_id.clone(), outcome: "skipped", reason: Some(reason), message_id: None }
    }
}

#[derive(Clone, Debug)]
struct Stop {
    kind: &'static str,
    detail: String,
    retry_ms: Option<i64>,
    approval: Option<(String, Value)>,
}

impl Stop {
    fn short(error: &ToolError) -> Self {
        match error.retry_after_seconds {
            None => Self { kind: "wallet", detail: if on_agency(&error.message) { error.message.clone() } else { format!("Waiting for money: {}", error.message) }, retry_ms: None, approval: None },
            Some(seconds) => Self { kind: "cap", detail: format!("Waiting for the spending cap: {}", error.message), retry_ms: Some(seconds as i64 * 1000), approval: None },
        }
    }
}

struct Hold {
    position: i64,
    until: String,
    zone: String,
}

impl Hold {
    fn of(position: i64, error: &ToolError) -> Option<Self> {
        let wait = error.waits_for.as_ref().filter(|w| w.kind == "send-window")?;
        let (until, zone) = wait.id.split_once(' ')?;
        Some(Self { position, until: until.to_owned(), zone: zone.to_owned() })
    }
}

#[derive(Default)]
struct Round {
    status: Option<&'static str>,
    detail: Option<String>,
    next: Option<i64>,
    outcomes: Vec<Outcome>,
    lost: Option<String>,
    stop: Option<Stop>,
    held: Option<(i64, String)>,
    not_before: Vec<Hold>,
    later: bool,
    batch_at: Option<i64>,
    batch_left: Option<Option<i64>>,
    spend_approved: Option<bool>,
    spend_raise: Option<Option<SpendRaise>>,
}

fn marks_of(review: bool, group: &[Item], data: &Value) -> Vec<(String, &'static str, Option<String>)> {
    if review {
        let status = str_at(data, "status");
        let unsent = matches!(status, Some("skipped" | "blocked"));
        let detail = data.get("statusDetail").and_then(Value::as_str).unwrap_or("");
        let trimmed = js::trim(detail).trim_end_matches(['.', '!']);
        let why = if !trimmed.is_empty() {
            trimmed
        } else if status == Some("blocked") {
            "not sent"
        } else {
            "not asked"
        };
        return group.iter().map(|i| if unsent { (i.record_id.clone(), "skipped", Some(format!("Skipped: {why}."))) } else { (i.record_id.clone(), "done", None) }).collect();
    }
    let mut out: Vec<(String, &'static str, Option<String>)> = data.get("enrolled").and_then(Value::as_array).into_iter().flatten().map(|id| (js_text(Some(id)), "done", None)).collect();
    for skipped in data.get("skipped").and_then(Value::as_array).into_iter().flatten() {
        out.push((js_text(skipped.get("recordId")), "skipped", Some(format!("Skipped: {}.", js_text(skipped.get("reason"))))));
    }
    out
}

fn marks_json(marks: &[(String, &'static str, Option<String>)]) -> Value {
    Value::Array(marks.iter().map(|(record_id, outcome, reason)| json!({ "record_id": record_id, "outcome": outcome, "reason": reason })).collect())
}

fn job_stopped() -> Error {
    Error::Tool(ToolError::invalid(JOB_STOPPED))
}

async fn still_open(tx: &Db, place: &Place, job_id: &str) -> Result<(), Error> {
    let live = one(tx, "SELECT status FROM bulk_jobs WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR SHARE", &with_place(place, [text(job_id)])).await?;
    if !live.is_some_and(|row| is_open(&row.string("status"))) {
        return Err(job_stopped());
    }
    Ok(())
}

async fn call_locked(records: &Arc<Records>, reader: &Db, scanned: &JobRow) -> Result<bool, Error> {
    let at = records.now();
    let Some(job) = fresh_job(reader, scanned).await? else { return Ok(false) };
    if !is_open(&job.status) || job.paused_at.is_some() || job.next_batch_at.is_some_and(|next| next > at) {
        return Ok(false);
    }
    let action = job.action.clone();
    let mut tenant = starter_of(&job)?;
    if job.action_type() == "enrol" {
        tenant.work = job.work();
    }
    let place = job.place();
    let surface = surface_of(&tenant);
    let agent = is_agent(&job.principal_kind);
    let planned = {
        let (job, place) = (&job, &place);
        records
            .platform()
            .database
            .with_tenant(&tenant, &TxOptions::default(), |tx| async move {
                let fresh = job.status == "scheduled" || (job.status == "waiting" && job.waiting_kind.as_deref() == Some("batch"));
                let batch_at = if fresh { job.next_batch_at.unwrap_or(at) } else { job.batch_at.unwrap_or(at) };
                let batch_left = job.batch_size.map(|size| if fresh { size } else { job.batch_left.unwrap_or(size) });
                let found = match due_items(&tx, place, &job.id, ROUND.min(batch_left.unwrap_or(ROUND)), at).await? {
                    Ok(found) => found,
                    Err(held) => return Ok(Err(held)),
                };
                let items: Vec<Item> = found.iter().map(Item::of).collect();
                let live = live_of(&tx, place, &items).await?;
                Ok(Ok((items, live, batch_at, batch_left)))
            })
            .await?
    };
    let (items, live, batch_at, batch_left) = match planned {
        Ok(planned) => planned,
        Err(held) => {
            record_round(records, &job, &tenant, Round { held: Some(held), ..Round::default() }).await?;
            return Ok(false);
        }
    };
    if items.is_empty() {
        record_round(records, &job, &tenant, Round { status: Some("finished"), ..Round::default() }).await?;
        return Ok(true);
    }
    let mut outcomes: Vec<Outcome> = items.iter().filter(|i| live.get(&i.record_id) != Some(&true)).map(|i| Outcome::skipped(i, "Skipped: the Record was deleted.".to_owned())).collect();
    let going: Vec<Item> = items.iter().filter(|i| live.get(&i.record_id) == Some(&true)).cloned().collect();
    let action_type = str_at(&action, "type").unwrap_or_default().to_owned();
    let review = action_type == "review-request";
    let groups: Vec<Vec<Item>> = if agent || review {
        going.iter().map(|i| vec![i.clone()]).collect()
    } else if going.is_empty() {
        Vec::new()
    } else {
        vec![going.clone()]
    };
    let tool = if review { "review-requests.send" } else { "workflows.enrol" };
    let input_of = |group: &[Item]| -> Value {
        if review {
            let mut input = Map::new();
            input.insert("contactId".into(), group.first().map_or(Value::Null, |i| json!(i.record_id)));
            for key in ["channel", "message", "override"] {
                if let Some(value) = action.get(key) {
                    input.insert(key.into(), value.clone());
                }
            }
            input.insert("bulkJobId".into(), json!(job.id));
            Value::Object(input)
        } else {
            json!({ "workflowId": action.get("workflowId").cloned().unwrap_or(Value::Null), "recordIds": group.iter().map(|i| i.record_id.clone()).collect::<Vec<_>>() })
        }
    };
    let calls: Vec<BatchCall> = groups
        .iter()
        .map(|group| {
            let joined = group.iter().map(|i| i.record_id.as_str()).collect::<Vec<_>>().join(",");
            let digest = hex(&Sha256::digest(joined.as_bytes()));
            let input = input_of(group);
            let (place, job_id, group) = (place.clone(), job.id.clone(), group.clone());
            let before_release: BeforeRelease = Arc::new(move |tx: Db, data: Value, _counted: BTreeMap<String, i64>| {
                let (place, job_id, group) = (place.clone(), job_id.clone(), group.clone());
                Box::pin(async move {
                    still_open(&tx, &place, &job_id).await?;
                    let marks = marks_of(review, &group, &data);
                    tx.query(
                        "UPDATE bulk_job_items i SET outcome = x.outcome, reason = x.reason FROM jsonb_to_recordset($4::jsonb) AS x(record_id uuid, outcome text, reason text)
           WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.job_id = $3 AND i.record_id = x.record_id AND i.outcome = 'not-started'",
                        &with_place(&place, [text(&job_id), Param::json(&marks_json(&marks))]),
                    )
                    .await?;
                    Ok(())
                }) as BoxFuture<'static, Result<(), Error>>
            });
            BatchCall {
                name: tool.to_owned(),
                input,
                operation_id: Some(json!(format!("bulk.{}.{}", job.id, &digest[..40]))),
                confirmed: job.by_person,
                before_release: Some(before_release),
                started_with: job.listed_as(),
                ..BatchCall::default()
            }
        })
        .collect();
    let results = if calls.is_empty() { Vec::new() } else { records.runtime().run_batch(calls, &tenant, surface).await? };
    let mut lost: Option<String> = None;
    let mut later = false;
    let mut stop: Option<Stop> = None;
    let mut not_before: Vec<Hold> = Vec::new();
    for (group, result) in groups.iter().zip(results) {
        let error = match result {
            CallResult::Ok { data, .. } => {
                let marks = marks_of(review, group, &data);
                for item in group {
                    let mark = marks.iter().find(|m| m.0 == item.record_id);
                    outcomes.push(Outcome {
                        position: item.position,
                        record_id: item.record_id.clone(),
                        outcome: if mark.is_some_and(|m| m.1 == "skipped") { "skipped" } else { "done" },
                        reason: mark.and_then(|m| m.2.clone()),
                        message_id: None,
                    });
                }
                continue;
            }
            CallResult::Err(error) => error,
        };
        if error.code == ErrorCode::InvalidInput && error.message == JOB_STOPPED {
            continue;
        }
        if let Some(hold) = group.first().and_then(|item| Hold::of(item.position, &error)) {
            not_before.push(hold);
            continue;
        }
        if review && error.code == ErrorCode::QuotaExceeded {
            if stop.is_none() {
                stop = Some(Stop::short(&error));
            }
            continue;
        }
        if review && error.code == ErrorCode::InvalidInput {
            for item in group {
                outcomes.push(Outcome::skipped(item, format!("Skipped: {}", error.message)));
            }
            continue;
        }
        if matches!(error.code, ErrorCode::Forbidden | ErrorCode::InvalidInput | ErrorCode::ApprovalRequired) {
            if lost.is_none() {
                lost = Some(error.message.clone());
            }
        } else if error.code == ErrorCode::NotFound {
            for item in group {
                outcomes.push(Outcome::skipped(item, "Skipped: the Record was deleted or is out of reach.".to_owned()));
            }
        } else {
            later = true;
            report(&Error::other(format!("bulk {action_type} {}: {tool} failed ({}): {}", job.id, error.code.as_str(), error.message)));
        }
    }
    let moved = !outcomes.is_empty() || !not_before.is_empty() || lost.is_some() || stop.is_some();
    record_round(records, &job, &tenant, Round { outcomes, lost, stop, not_before, later, batch_at: Some(batch_at), batch_left: Some(batch_left), ..Round::default() }).await?;
    Ok(moved)
}

enum Plan {
    Wait,
    Declined(String),
    Full,
    Held { held: (i64, String), spend_approved: bool, spend_raise: Option<SpendRaise> },
    Finished { spend_approved: bool, spend_raise: Option<SpendRaise> },
    Go(Box<Going>),
}

struct Going {
    items: Vec<Item>,
    gone: Vec<Item>,
    batch_at: i64,
    batch_left: Option<i64>,
    spend_approved: bool,
    spend_raise: Option<SpendRaise>,
    approval: Option<(String, i64)>,
    ask: Option<(String, Value)>,
}

fn asked_request(asked: &Value, tenant: &TenantContext, job: &JobRow) -> PermissionRequest {
    let request = asked.get("request").cloned().unwrap_or(Value::Null);
    let surface = str_at(&request, "surface").and_then(Surface::parse).unwrap_or(Surface::Mcp);
    let tool = request.get("tool").cloned().unwrap_or(Value::Null);
    let checked = CheckedTool {
        name: str_at(&tool, "name").unwrap_or_default().to_owned(),
        permission: tool.get("permission").filter(|p| !p.is_null()).map(|p| Right {
            module: str_at(p, "module").unwrap_or_default().to_owned(),
            action: str_at(p, "action").and_then(RoleAction::parse).unwrap_or(RoleAction::View),
        }),
        action_class: tool.get("actionClass").and_then(|c| serde_json::from_value::<ActionClass>(c.clone()).ok()),
        ..CheckedTool::default()
    };
    let mut out = PermissionRequest::new(tenant.clone(), surface, checked);
    if let Some(input) = request.get("input") {
        out.input = input.clone();
    }
    out.cost_estimate = request.get("costEstimate").filter(|c| !c.is_null()).and_then(|c| serde_json::from_value::<CostEstimate>(c.clone()).ok());
    out.started_with = job.listed_as();
    out
}

fn spend_tool() -> CheckedTool {
    CheckedTool {
        name: "records.bulk.start".to_owned(),
        permission: Some(Right { module: "conversations".to_owned(), action: RoleAction::Send }),
        action_class: Some(ActionClass::Irreversible),
        ..CheckedTool::default()
    }
}

fn spend_request(tenant: &TenantContext, surface: Surface, job: &JobRow, unit: &CostEstimate, n: usize, input: Value) -> PermissionRequest {
    let mut request = PermissionRequest::new(tenant.clone(), surface, spend_tool());
    request.started_with = job.listed_as();
    request.input = input;
    request.cost_estimate = Some(CostEstimate { amount_micros: n as i64 * unit.amount_micros, currency: unit.currency.clone(), description: format!("{n} more messages of a bulk send") });
    request
}

async fn fits(tx: &Db, permissions: &dyn PermissionCheck, mut request: PermissionRequest) -> Result<&'static str, Error> {
    tx.batch("SAVEPOINT bulk_spend").await?;
    request.db = Some(tx.clone());
    let decision = permissions.check(&request).await;
    tx.batch("ROLLBACK TO SAVEPOINT bulk_spend").await?;
    tx.batch("RELEASE SAVEPOINT bulk_spend").await?;
    Ok(match decision? {
        PermissionDecision::Allow { .. } => "allow",
        PermissionDecision::ApprovalRequired { .. } => "over",
        PermissionDecision::Deny { .. } => "deny",
    })
}

#[allow(clippy::too_many_arguments)]
async fn send_plan(tx: &Db, permissions: &dyn PermissionCheck, tenant: &TenantContext, surface: Surface, job: &JobRow, place: &Place, at: i64, agent: bool, priced: Option<&CostEstimate>) -> Result<Plan, Error> {
    let mut spend_approved = job.spend_approved;
    let mut spend_raise = job.spend_raise.clone();
    let mut approval: Option<(String, i64)> = None;
    if let (true, Some(approval_id), Some(asked)) = (job.status == "waiting" && job.waiting_kind.as_deref() == Some("approval"), &job.approval_id, &job.approval_ask) {
        if str_at(asked, "type") == Some("spend") {
            let mut request = asked_request(asked, tenant, job);
            request.sensitive = false;
            request.approval_id = Some(approval_id.clone());
            request.operation_id = Some(format!("bulk.{}.spend.{approval_id}", job.id));
            request.db = Some(tx.clone());
            match permissions.check(&request).await? {
                PermissionDecision::ApprovalRequired { .. } => return Ok(Plan::Wait),
                PermissionDecision::Deny { reason, .. } => return Ok(Plan::Declined(reason)),
                PermissionDecision::Allow { .. } => {
                    spend_approved = true;
                    spend_raise = Some(SpendRaise { approval_id: approval_id.clone(), before: asked.get("counted").and_then(Value::as_f64).map_or(0, |n| n as i64) });
                }
            }
        } else {
            approval = Some((approval_id.clone(), asked.get("position").and_then(Value::as_i64).unwrap_or(0)));
        }
    }
    let fresh = job.status == "scheduled" || (job.status == "waiting" && job.waiting_kind.as_deref() == Some("batch"));
    let batch_at = if fresh { job.next_batch_at.unwrap_or(at) } else { job.batch_at.unwrap_or(at) };
    let batch_left = job.batch_size.map(|size| if fresh { size } else { job.batch_left.unwrap_or(size) });
    let first = one(
        tx,
        "SELECT coalesce(
           (SELECT position FROM bulk_job_items WHERE sub_account_id = $1 AND account_id = $2 AND job_id = $3 AND outcome = 'not-started' AND (not_before IS NULL OR not_before <= $4) ORDER BY position LIMIT 1),
           (SELECT position FROM bulk_job_items WHERE sub_account_id = $1 AND account_id = $2 AND job_id = $3 AND outcome = 'not-started' ORDER BY position LIMIT 1)) AS position",
        &with_place(place, [text(&job.id), text(iso_ms(at))]),
    )
    .await?;
    let Some(first) = first.and_then(|row| row.i64("position")) else { return Ok(Plan::Finished { spend_approved, spend_raise }) };
    let recent: Vec<String> = rows(
        tx,
        "SELECT message_id FROM bulk_job_items WHERE sub_account_id = $1 AND account_id = $2 AND job_id = $3 AND position >= $4 AND position < $5 AND message_id IS NOT NULL",
        &with_place(place, [text(&job.id), Param::from(0.max(first - IN_FLIGHT_WINDOW)), Param::from(first)]),
    )
    .await?
    .iter()
    .map(|row| row.string("message_id"))
    .collect();
    let room = IN_FLIGHT - unsettled_sends(tx, &recent).await?;
    if room <= 0 {
        return Ok(Plan::Full);
    }
    let size = ROUND.min(room).min(batch_left.unwrap_or(ROUND));
    let open = match &job.send_window {
        None => None,
        Some(kept) => Some(open_zones(tx, place, &job.id, kept, at).await?),
    };
    if let Some((zones, held)) = &open {
        if zones.is_empty() {
            return Ok(Plan::Held { held: held.clone(), spend_approved, spend_raise });
        }
    }
    let found = match &open {
        None => match due_items(tx, place, &job.id, size, at).await? {
            Ok(found) => found,
            Err(held) => return Ok(Plan::Held { held, spend_approved, spend_raise }),
        },
        Some((zones, _)) => {
            let zone = job.send_window.as_ref().and_then(|kept| str_at(kept, "zone")).unwrap_or("UTC");
            rows(
                tx,
                "SELECT position, record_id FROM bulk_job_items WHERE sub_account_id = $1 AND account_id = $2 AND job_id = $3 AND outcome = 'not-started'
               AND coalesce(zone, $5) = ANY ($6::text[]) AND (not_before IS NULL OR not_before <= $7) ORDER BY position LIMIT $4",
                &with_place(place, [text(&job.id), Param::from(size), text(zone), Param::array(zones), text(iso_ms(at))]),
            )
            .await?
        }
    };
    let items: Vec<Item> = found.iter().map(Item::of).collect();
    let live = live_of(tx, place, &items).await?;
    let gone: Vec<Item> = items.iter().filter(|i| live.get(&i.record_id) != Some(&true)).cloned().collect();
    let mut going: Vec<Item> = items.iter().filter(|i| live.get(&i.record_id) == Some(&true)).cloned().collect();
    let mut ask: Option<(String, Value)> = None;
    let unit = if agent && !spend_approved && !going.is_empty() { priced } else { None };
    if let Some(unit) = unit.filter(|unit| agent && !spend_approved && unit.amount_micros > 0 && !going.is_empty()) {
        if fits(tx, permissions, spend_request(tenant, surface, job, unit, going.len(), json!({ "id": job.id }))).await? != "allow" {
            let mut lo = 0usize;
            let mut hi = going.len() - 1;
            while lo < hi {
                let mid = (lo + hi).div_ceil(2);
                if fits(tx, permissions, spend_request(tenant, surface, job, unit, mid, json!({ "id": job.id }))).await? == "allow" {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            let allowed = lo;
            going.truncate(allowed);
            let rest: Vec<String> = rows(
                tx,
                "SELECT record_id FROM bulk_job_items WHERE sub_account_id = $1 AND account_id = $2 AND job_id = $3 AND outcome = 'not-started' ORDER BY position OFFSET $4",
                &with_place(place, [text(&job.id), Param::from(gone.len() + allowed)]),
            )
            .await?
            .iter()
            .map(|row| row.string("record_id"))
            .collect();
            let input = json!({ "id": job.id, "recordIds": rest });
            let mut filed = spend_request(tenant, surface, job, unit, allowed + rest.len(), input.clone());
            filed.db = Some(tx.clone());
            if let PermissionDecision::ApprovalRequired { approval_id, .. } = permissions.check(&filed).await? {
                let asked = spend_request(tenant, surface, job, unit, allowed + rest.len(), input);
                let request = json!({
                    "surface": surface.as_str(),
                    "tool": { "name": "records.bulk.start", "permission": { "module": "conversations", "action": "send" }, "actionClass": "irreversible" },
                    "input": asked.input,
                    "costEstimate": asked.cost_estimate,
                });
                ask = Some((approval_id, json!({ "type": "spend", "request": request, "counted": counted_on_grant(tx, place, &job.id).await? })));
            }
        }
    }
    Ok(Plan::Go(Box::new(Going { items: going, gone, batch_at, batch_left, spend_approved, spend_raise, approval, ask })))
}

fn send_input(action: &Value, record_id: &str, job_id: &str) -> Value {
    let mut input = Map::new();
    input.insert("contactId".into(), json!(record_id));
    for key in ["channel", "body"] {
        if let Some(value) = action.get(key) {
            input.insert(key.into(), value.clone());
        }
    }
    input.insert("bulkJobId".into(), json!(job_id));
    input.insert("purpose".into(), action.get("purpose").filter(|p| !p.is_null()).cloned().unwrap_or_else(|| json!("marketing")));
    if str_at(action, "channel") == Some("email") {
        if action.get("subject").is_some() || action.get("emailTemplateId").is_none() {
            input.insert("subject".into(), action.get("subject").filter(|s| !s.is_null()).cloned().unwrap_or_else(|| json!("")));
        }
        for key in ["from", "fromName", "replyTo", "emailTemplateId", "emailTemplateVersion", "previewText", "variables"] {
            if let Some(value) = action.get(key) {
                input.insert(key.into(), value.clone());
            }
        }
    }
    if let Some(value) = action.get("channelAccountId") {
        input.insert("channelAccountId".into(), value.clone());
    }
    Value::Object(input)
}

async fn send_locked(records: &Arc<Records>, reader: &Db, scanned: &JobRow) -> Result<bool, Error> {
    let at = records.now();
    let Some(job) = fresh_job(reader, scanned).await? else { return Ok(false) };
    if !is_open(&job.status) || job.paused_at.is_some() || job.waiting_kind.as_deref() == Some("wallet") || job.next_batch_at.is_some_and(|next| next > at) {
        return Ok(false);
    }
    let tenant = starter_of(&job)?;
    let place = job.place();
    let action = job.action.clone();
    let surface = surface_of(&tenant);
    let agent = is_agent(&job.principal_kind);
    let runtime = records.runtime();
    let permissions = records.permissions();

    let spend_asked = job.status == "waiting"
        && job.waiting_kind.as_deref() == Some("approval")
        && job.approval_id.is_some()
        && job.approval_ask.as_ref().and_then(|ask| str_at(ask, "type")) == Some("spend");
    let mut priced: Option<CostEstimate> = None;
    if agent && !job.spend_approved && !spend_asked {
        let first = rows(
            reader,
            "SELECT i.record_id FROM bulk_job_items i
           JOIN records r ON r.sub_account_id = i.sub_account_id AND r.account_id = i.account_id AND r.id = i.record_id AND r.deleted_at IS NULL
         WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.job_id = $3 AND i.outcome = 'not-started' ORDER BY i.position LIMIT 1",
            &with_place(&place, [text(&job.id)]),
        )
        .await?;
        if let Some(contact_id) = first.first().map(|row| row.string("record_id")) {
            priced = message_cost(runtime, &tenant, &action, Some(&contact_id), Reads::Runtime(runtime, &tenant)).await?;
        }
    }

    let plan = {
        let (permissions, tenant_at, job_at, place_at, priced) = (&*permissions, &tenant, &job, &place, priced.as_ref());
        records
            .platform()
            .database
            .with_tenant(&tenant, &TxOptions::default(), |tx| async move { send_plan(&tx, permissions, tenant_at, surface, job_at, place_at, at, agent, priced).await })
            .await?
    };
    let plan = match plan {
        Plan::Wait => {
            record_round(records, &job, &tenant, Round { status: Some("waiting"), next: Some(at + RECHECK_MS), ..Round::default() }).await?;
            return Ok(false);
        }
        Plan::Declined(reason) => {
            record_round(
                records,
                &job,
                &tenant,
                Round { status: Some("cancelled"), detail: Some(format!("Stopped: a person did not approve spending past the Grant's cap ({reason})")), ..Round::default() },
            )
            .await?;
            return Ok(true);
        }
        Plan::Full => return Ok(false),
        Plan::Held { held, spend_approved, spend_raise } => {
            record_round(records, &job, &tenant, Round { held: Some(held), spend_approved: Some(spend_approved), spend_raise: Some(spend_raise), ..Round::default() }).await?;
            return Ok(false);
        }
        Plan::Finished { spend_approved, spend_raise } => {
            record_round(records, &job, &tenant, Round { status: Some("finished"), spend_approved: Some(spend_approved), spend_raise: Some(spend_raise), ..Round::default() }).await?;
            return Ok(true);
        }
        Plan::Go(going) => *going,
    };

    let calls: Vec<(i64, String, BatchCall)> = plan
        .items
        .iter()
        .map(|item| {
            let (place, job_id, principal_id, position) = (place.clone(), job.id.clone(), job.principal_id.clone(), item.position);
            let before_release: BeforeRelease = Arc::new(move |tx: Db, data: Value, counted: BTreeMap<String, i64>| {
                let (place, job_id, principal_id) = (place.clone(), job_id.clone(), principal_id.clone());
                Box::pin(async move {
                    still_open(&tx, &place, &job_id).await?;
                    let message_id = data.get("id").and_then(Value::as_str).map(str::to_owned);
                    let grant = if agent { Some(counted.get(&principal_id).copied().unwrap_or(0)) } else { None };
                    tx.query(
                        "UPDATE bulk_job_items SET outcome = 'done', reason = $7, message_id = $5, grant_micros = $6 WHERE sub_account_id = $1 AND account_id = $2 AND job_id = $3 AND position = $4",
                        &with_place(&place, [text(&job_id), Param::from(position), Param::from(message_id), Param::from(grant), Param::from(lacked(&data))]),
                    )
                    .await?;
                    Ok(())
                }) as BoxFuture<'static, Result<(), Error>>
            });
            let call = BatchCall {
                name: "conversations.send".to_owned(),
                input: send_input(&action, &item.record_id, &job.id),
                operation_id: Some(json!(format!("bulk.{}.{}", job.id, item.record_id))),
                approval_id: plan.approval.as_ref().filter(|(_, at)| *at == item.position).map(|(id, _)| id.clone()),
                for_approval: plan.spend_raise.as_ref().map(|raise| raise.approval_id.clone()),
                confirmed: job.by_person,
                before_release: Some(before_release),
                started_with: job.listed_as(),
                ..BatchCall::default()
            };
            (item.position, item.record_id.clone(), call)
        })
        .collect();
    let mut result_of: Vec<Option<CallResult>> = calls.iter().map(|_| None).collect();
    let groups: Vec<Vec<usize>> = if agent && calls.len() > 1 { vec![vec![0], (1..calls.len()).collect()] } else { vec![(0..calls.len()).collect()] };
    for group in groups {
        if group.is_empty() {
            continue;
        }
        let mut ordered = group.clone();
        ordered.sort_by(|a, b| calls[*a].1.cmp(&calls[*b].1));
        let lanes = LANES.min(ordered.len().div_ceil(LANE_MIN));
        let size = ordered.len().div_ceil(lanes);
        let parts: Vec<Vec<usize>> = (0..lanes).map(|n| ordered.iter().skip(n * size).take(size).copied().collect()).collect();
        let got = join_all(parts.iter().map(|part| runtime.run_batch(part.iter().map(|i| calls[*i].2.clone()).collect(), &tenant, surface))).await;
        let got: Vec<Vec<CallResult>> = got.into_iter().collect::<Result<_, _>>()?;
        let mut halt = false;
        for (part, answered) in parts.iter().zip(got) {
            for (i, result) in part.iter().zip(answered) {
                if let CallResult::Err(error) = &result {
                    if matches!(error.code, ErrorCode::ApprovalRequired | ErrorCode::QuotaExceeded | ErrorCode::Forbidden) {
                        halt = true;
                    }
                }
                result_of[*i] = Some(result);
            }
        }
        if halt {
            break;
        }
    }

    let mut outcomes: Vec<Outcome> = plan.gone.iter().map(|g| Outcome::skipped(g, "Skipped: the Contact was deleted.".to_owned())).collect();
    let mut stop: Option<Stop> = None;
    let mut lost: Option<String> = None;
    let mut later = false;
    let mut not_before: Vec<Hold> = Vec::new();
    for ((position, record_id, _), result) in calls.iter().zip(result_of) {
        let Some(result) = result else { continue };
        let item = Item { position: *position, record_id: record_id.clone() };
        let error = match result {
            CallResult::Ok { data, .. } => {
                let reason = if str_at(&data, "status") == Some("blocked") { data.get("statusDetail").and_then(Value::as_str).map(str::to_owned) } else { lacked(&data) };
                outcomes.push(Outcome { position: *position, record_id: record_id.clone(), outcome: "done", reason, message_id: data.get("id").and_then(Value::as_str).map(str::to_owned) });
                continue;
            }
            CallResult::Err(error) => error,
        };
        if let Some(hold) = Hold::of(*position, &error) {
            not_before.push(hold);
            continue;
        }
        match error.code {
            ErrorCode::QuotaExceeded => {
                if stop.is_none() {
                    stop = Some(Stop::short(&error));
                }
            }
            ErrorCode::ApprovalRequired => {
                if stop.is_none() {
                    stop = Some(Stop {
                        kind: "approval",
                        detail: format!("Waiting for a person to approve a message: {}", error.message),
                        retry_ms: None,
                        approval: error.approval.as_ref().map(|approval| (approval.id.clone(), json!({ "type": "send", "position": position }))),
                    });
                }
            }
            ErrorCode::Forbidden => {
                if plan.approval.as_ref().is_some_and(|(_, at)| at == position) {
                    outcomes.push(Outcome::skipped(&item, format!("Skipped: {}", error.message)));
                } else if lost.is_none() {
                    lost = Some(error.message.clone());
                }
            }
            ErrorCode::NotFound => outcomes.push(Outcome::skipped(&item, "Skipped: the Contact was deleted or is out of reach.".to_owned())),
            ErrorCode::InvalidInput => {
                if error.message != JOB_STOPPED {
                    outcomes.push(Outcome::skipped(&item, format!("Skipped: {}", error.message)));
                }
            }
            _ => {
                later = true;
                report(&Error::other(format!("bulk send {}: conversations.send for {record_id} failed ({}): {}", job.id, error.code.as_str(), error.message)));
            }
        }
    }
    if let Some(ask) = plan.ask {
        if stop.is_none() {
            stop = Some(Stop { kind: "approval", detail: "Waiting for a person to approve spending past the Grant's cap.".to_owned(), retry_ms: None, approval: Some(ask) });
        }
    }
    let moved = !outcomes.is_empty() || !not_before.is_empty() || stop.is_some() || lost.is_some();
    record_round(
        records,
        &job,
        &tenant,
        Round {
            outcomes,
            lost,
            stop,
            not_before,
            later,
            batch_at: Some(plan.batch_at),
            batch_left: Some(plan.batch_left),
            spend_approved: Some(plan.spend_approved),
            spend_raise: Some(plan.spend_raise),
            ..Round::default()
        },
    )
    .await?;
    Ok(moved)
}

async fn record_round(records: &Arc<Records>, scanned: &JobRow, tenant: &TenantContext, round: Round) -> Result<(), Error> {
    let place = scanned.place();
    let (place, round) = (&place, &round);
    records
        .platform()
        .database
        .with_tenant(tenant, &TxOptions::default(), |tx| async move {
            let found = one(&tx, &format!("{JOB_ALONE} WHERE j.sub_account_id = $1 AND j.account_id = $2 AND j.id = $3 FOR UPDATE"), &with_place(place, [text(&scanned.id)])).await?;
            let Some(job) = found.as_ref().map(JobRow::of) else { return Ok(()) };
            let outcomes = &round.outcomes;
            let settled: Vec<Value> = outcomes.iter().filter(|o| o.outcome != "done").map(|o| json!({ "position": o.position, "outcome": o.outcome, "reason": o.reason })).collect();
            if !settled.is_empty() {
                tx.query(
                    "UPDATE bulk_job_items i SET outcome = x.outcome, reason = x.reason FROM jsonb_to_recordset($4::jsonb) AS x(position int, outcome text, reason text)
           WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.job_id = $3 AND i.position = x.position AND i.outcome = 'not-started'",
                    &with_place(place, [text(&job.id), Param::json(&Value::Array(settled))]),
                )
                .await?;
            }
            if !round.not_before.is_empty() {
                let holds: Vec<Value> = round.not_before.iter().map(|h| json!({ "position": h.position, "until": h.until, "zone": h.zone })).collect();
                tx.query(
                    "UPDATE bulk_job_items i SET not_before = x.until, zone = coalesce(i.zone, x.zone) FROM jsonb_to_recordset($4::jsonb) AS x(position int, until timestamptz, zone text)
           WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.job_id = $3 AND i.position = x.position AND i.outcome = 'not-started'",
                    &with_place(place, [text(&job.id), Param::json(&Value::Array(holds))]),
                )
                .await?;
            }
            let lost = round.lost.as_deref().filter(|lost| !lost.is_empty()).map(without_grant_id).map(|lost| match job.action_type() {
                "send" => format!("Not sent. {lost}"),
                _ => format!("Not done: the job could not go on. {lost}"),
            });
            if let Some(reason) = &lost {
                tx.query(
                    "UPDATE bulk_job_items SET outcome = 'failed', reason = $4 WHERE sub_account_id = $1 AND account_id = $2 AND job_id = $3 AND outcome = 'not-started'",
                    &with_place(place, [text(&job.id), text(reason)]),
                )
                .await?;
            }
            let left = one(
                &tx,
                "SELECT count(*) AS n FROM bulk_job_items WHERE sub_account_id = $1 AND account_id = $2 AND job_id = $3 AND outcome = 'not-started'",
                &with_place(place, [text(&job.id)]),
            )
            .await?
            .and_then(|row| row.i64("n"))
            .unwrap_or(0);
            let at = records.now();
            let handled = outcomes.len() as i64;
            let batch_left = match round.batch_left {
                None => job.batch_left,
                Some(None) => None,
                Some(Some(left)) => Some(0.max(left - handled)),
            };
            let batch_at = round.batch_at.or(job.batch_at);
            let mut waiting: Option<String> = None;
            let mut detail: Option<String> = None;
            let mut next: Option<i64> = None;
            let mut approval: Option<(String, Value)> = None;
            let mut events: Vec<BusinessEventInput> = Vec::new();
            let status: String = if !is_open(&job.status) {
                detail = job.waiting_detail.clone();
                job.status.clone()
            } else if round.status == Some("cancelled") {
                "cancelled".to_owned()
            } else if round.status == Some("finished") || lost.is_some() || left == 0 {
                "finished".to_owned()
            } else if round.status == Some("waiting") {
                waiting = job.waiting_kind.clone();
                detail = job.waiting_detail.clone();
                next = round.next;
                approval = match (&job.approval_id, &job.approval_ask) {
                    (Some(id), Some(ask)) => Some((id.clone(), ask.clone())),
                    _ => None,
                };
                "waiting".to_owned()
            } else if let Some(stop) = &round.stop {
                waiting = Some(stop.kind.to_owned());
                detail = Some(stop.detail.clone());
                next = if stop.kind == "wallet" { None } else { Some(at + stop.retry_ms.unwrap_or(RECHECK_MS)) };
                approval = stop.approval.clone();
                if stop.kind == "wallet" {
                    events.push(wallet_attention(&job.id, &stop.detail));
                }
                "waiting".to_owned()
            } else if let Some((until, held)) = &round.held {
                waiting = Some("batch".to_owned());
                next = Some(*until);
                detail = Some(held.clone());
                "waiting".to_owned()
            } else if round.later {
                next = Some(at + RECHECK_MS);
                "running".to_owned()
            } else if let (Some(size), Some(every), Some(0)) = (job.batch_size, job.every_minutes, batch_left) {
                waiting = Some("batch".to_owned());
                let then = batch_at.unwrap_or(at) + every * 60_000;
                next = Some(then);
                detail = Some(format!("The next batch of {size} goes at {}.", iso_ms(then)));
                "waiting".to_owned()
            } else {
                "running".to_owned()
            };
            if let Some(given) = round.detail.as_ref().or(lost.as_ref()) {
                detail = Some(given.clone());
            }
            let raise = match &round.spend_raise {
                None => job.spend_raise.clone(),
                Some(raise) => raise.clone(),
            };
            let ended = status == "finished" || status == "cancelled";
            tx.query(
                "UPDATE bulk_jobs SET status = $4, next_batch_at = $5, waiting_kind = $6, waiting_detail = $7, batch_at = $8, batch_left = $9, approval_id = $10, approval_ask = $11::jsonb,
           spend_approved = $12, spend_raise = $13::jsonb, finished_at = CASE WHEN $4 IN ('finished', 'cancelled') THEN coalesce(finished_at, now()) END,
           held_at = coalesce($14, held_at), version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                &with_place(
                    place,
                    [
                        text(&job.id),
                        text(&status),
                        Param::from(next.map(iso_ms)),
                        Param::from(waiting.clone()),
                        Param::from(detail),
                        Param::from(batch_at.map(iso_ms)),
                        Param::from(batch_left),
                        Param::from(approval.as_ref().map(|(id, _)| id.clone())),
                        approval.as_ref().map_or(Param::Null, |(_, ask)| Param::json(ask)),
                        Param::from(round.spend_approved.unwrap_or(job.spend_approved)),
                        raise.as_ref().map_or(Param::Null, |raise| Param::json(&raise.to_json())),
                        Param::from(matches!(waiting.as_deref(), Some("wallet" | "cap")).then(|| iso_ms(at))),
                    ],
                ),
            )
            .await?;
            if let Some(raise) = raise.as_ref().filter(|_| ended) {
                settle_raise(records, &tx, tenant, &job, raise).await?;
            }
            let lines: Vec<ChangeLine> = outcomes
                .iter()
                .map(|o| ChangeLine::new(format!("bulk-{}", job.action_type()), &o.record_id, None, Some(object(json!({ "jobId": job.id, "outcome": o.outcome, "reason": o.reason, "messageId": o.message_id }))), None, 1))
                .collect();
            events.extend(ended_event(&job).filter(|_| ended && is_open(&job.status)));
            if lines.is_empty() && events.is_empty() {
                return Ok(());
            }
            if outcomes.iter().any(|o| !without_of(o.reason.as_deref()).is_empty()) {
                events.extend(without_attention(&tx, &job).await?);
            }
            let count = |what: &str| outcomes.iter().filter(|o| o.outcome == what).count();
            events.push(BusinessEventInput::new(
                "records.bulk.batch",
                object(json!({ "jobId": job.id, "sent": count("done"), "skipped": count("skipped"), "failed": count("failed"), "records": outcomes.len() })),
            ));
            append_action(&tx, tenant, &ActionInput { action: "records.bulk.start".to_owned(), action_class: Some(ActionClass::Irreversible), lines, events, ..ActionInput::default() }, &AppendOptions::default()).await?;
            Ok(())
        })
        .await
}

async fn due_items(tx: &Db, place: &Place, job_id: &str, size: i64, at: i64) -> Result<Result<Vec<Row>, (i64, String)>, Error> {
    let found = rows(
        tx,
        "SELECT position, record_id FROM bulk_job_items WHERE sub_account_id = $1 AND account_id = $2 AND job_id = $3 AND outcome = 'not-started'
           AND (not_before IS NULL OR not_before <= $5) ORDER BY position LIMIT $4",
        &with_place(place, [text(job_id), Param::from(size), text(iso_ms(at))]),
    )
    .await?;
    if !found.is_empty() {
        return Ok(Ok(found));
    }
    let next = one(
        tx,
        "SELECT not_before, zone FROM bulk_job_items WHERE sub_account_id = $1 AND account_id = $2 AND job_id = $3 AND outcome = 'not-started' ORDER BY not_before LIMIT 1",
        &with_place(place, [text(job_id)]),
    )
    .await?;
    let Some(next) = next else { return Ok(Ok(found)) };
    let until = next.ms("not_before").unwrap_or(at).max(at + 1000);
    let zone = next.str("zone").filter(|z| is_time_zone(z)).unwrap_or_else(|| "UTC".to_owned());
    Ok(Err((until, format!("Waiting for the send window: the next messages go {}.", in_words(until, &zone)))))
}

async fn open_zones(tx: &Db, place: &Place, job_id: &str, kept: &Value, at: i64) -> Result<(Vec<String>, (i64, String)), Error> {
    let kept_zone = str_at(kept, "zone").unwrap_or_default();
    let groups = rows(
        tx,
        "SELECT coalesce(zone, $4) AS zone, min(not_before) AS soonest, bool_or(not_before IS NULL OR not_before <= $5) AS due
       FROM bulk_job_items WHERE sub_account_id = $1 AND account_id = $2 AND job_id = $3 AND outcome = 'not-started' GROUP BY 1",
        &with_place(place, [text(job_id), text(kept_zone), text(iso_ms(at))]),
    )
    .await?;
    let window = kept.get("window").filter(|w| !w.is_null());
    let days: Option<HashSet<i64>> = window.map(|w| w.get("days").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_i64).collect());
    let hours = window.map(|w| (str_at(w, "opens").unwrap_or_default(), str_at(w, "closes").unwrap_or_default()));
    let no_quiet: HashSet<String> = HashSet::new();
    let mut zones: Vec<String> = Vec::new();
    let mut until: Option<i64> = None;
    for group in &groups {
        let named = group.string("zone");
        let zone = if is_time_zone(&named) { named.as_str() } else { kept_zone };
        let shut = hours.and_then(|(opens, closes)| shut_until(Some(OpenHours { opens, closes }), &no_quiet, zone, at, days.as_ref()));
        let due = group.bool("due") == Some(true);
        if shut.is_none() && due {
            zones.push(named.clone());
            continue;
        }
        let then = shut.unwrap_or(at).max(if due { at } else { group.ms("soonest").unwrap_or(at) });
        until = Some(until.map_or(then, |until| until.min(then)));
    }
    let when = match until {
        Some(until) => until.max(at + 1000),
        None => at + RECHECK_MS,
    };
    let detail = if hours.is_none() {
        format!("It waits for its recipients' local time: the next go at {}.", iso_ms(when))
    } else {
        format!("Outside its send window: the next batch goes at {}.", iso_ms(when))
    };
    Ok((zones, (when, detail)))
}

fn wallet_attention(job_id: &str, detail: &str) -> BusinessEventInput {
    let (title, once) = if on_agency(detail) { ("A bulk send is paused", "they are running again") } else { ("A bulk send is paused: the Wallet is too low", "the Wallet can pay") };
    BusinessEventInput::new(
        "records.bulk.waiting",
        object(json!({
            "jobId": job_id,
            "attention": {
                "key": WALLET_ATTENTION,
                "kind": "bulk-send-waiting",
                "title": title,
                "detail": format!(
                    "{} Resume it once {once}: it carries on where it stopped.",
                    detail.strip_prefix("Waiting for money: ").unwrap_or(detail)
                ),
                "about": { "kind": "bulk-job", "id": job_id },
                "fix": { "label": "Resume the waiting sends", "tool": "records.bulk.resume", "input": {}, "url": null },
                "deadline": null,
                "right": { "module": "contacts", "action": "edit" },
            },
        })),
    )
}

fn lacked(message: &Value) -> Option<String> {
    let fields = strings(message.get("without"));
    (!fields.is_empty()).then(|| went_without_words(&fields))
}

fn without_of(reason: Option<&str>) -> Vec<String> {
    reason.map(fields_said_empty).unwrap_or_default()
}

async fn without_attention(tx: &Db, job: &JobRow) -> Result<Vec<BusinessEventInput>, Error> {
    let told = rows(
        tx,
        "SELECT outcome = 'done' AS sent, reason, count(*) AS n FROM bulk_job_items
          WHERE sub_account_id = $1 AND account_id = $2 AND job_id = $3 AND outcome <> 'not-started' AND reason IS NOT NULL GROUP BY 1, 2",
        &with_place(&job.place(), [text(&job.id)]),
    )
    .await?;
    let mut counts: BTreeMap<(String, bool), i64> = BTreeMap::new();
    for row in &told {
        for field in without_of(row.str("reason").as_deref()) {
            *counts.entry((field, row.bool("sent") != Some(true))).or_default() += row.i64("n").unwrap_or(0);
        }
    }
    let campaign = str_at(&job.source, "id").filter(|_| str_at(&job.source, "module") == Some("marketing"));
    let feed = job.listed_as().is_some_and(|tool| tool.starts_with("email-campaigns.rss."));
    let (of, label, page) = match campaign {
        Some(id) => ("This Campaign", "Open the Campaign", format!("marketing/emails/{}{id}", if feed { "rss/" } else { "" })),
        None => ("This bulk send", "Open bulk actions", "contacts/bulk-actions".to_owned()),
    };
    Ok(counts
        .into_iter()
        .map(|((field, held), n)| {
            let mut item = without_item(of, &field, held);
            let many = item.as_object_mut().and_then(|item| item.remove("many"));
            if let Some(many) = many.filter(|_| n > 1) {
                item["title"] = json!(js_text(Some(&many)).replace("{count}", &n.to_string()));
            }
            item["key"] = json!(format!("bulk-without:{}:{}{field}", job.id, if held { "held:" } else { "" }));
            item["kind"] = json!("bulk-message-without");
            item["about"] = json!({ "kind": "bulk-job", "id": job.id });
            item["fix"] = json!({ "label": label, "tool": null, "input": null, "url": fix_page(Some(&job.sub_account_id), &page) });
            item["right"] = json!({ "module": if campaign.is_some() { "marketing" } else { "contacts" }, "action": "edit" });
            BusinessEventInput::new("records.bulk.went-without", object(json!({ "jobId": job.id, "attention": item })))
        })
        .collect())
}

async fn settle(records: &Records, job: &JobRow, reason: &str) -> Result<(), Error> {
    let place = job.place();
    let tenant = TenantContext::new(&job.account_id, Some(job.sub_account_id.clone()), Principal::new(PrincipalKind::System, "records.bulk"), 1);
    let (place, tenant) = (&place, &tenant);
    records
        .platform()
        .database
        .with_tenant(tenant, &TxOptions::default(), |tx| async move {
            let locked = tx
                .query(
                    "SELECT 1 FROM bulk_jobs WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND status IN ('scheduled', 'queued', 'running', 'waiting') FOR UPDATE SKIP LOCKED",
                    &with_place(place, [text(&job.id)]),
                )
                .await?;
            if locked.is_empty() {
                return Ok(());
            }
            tx.query(
                "UPDATE bulk_job_items SET outcome = 'failed', reason = $4 WHERE sub_account_id = $1 AND account_id = $2 AND job_id = $3 AND outcome = 'not-started'",
                &with_place(place, [text(&job.id), text(reason)]),
            )
            .await?;
            tx.query(
                "UPDATE bulk_jobs SET status = 'finished', next_batch_at = NULL, waiting_kind = NULL, waiting_detail = $4, finished_at = now(), version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                &with_place(place, [text(&job.id), text(reason)]),
            )
            .await?;
            if let Some(ended) = ended_event(job) {
                append_action(&tx, tenant, &ActionInput { action: "records.bulk.start".to_owned(), events: vec![ended], ..ActionInput::default() }, &AppendOptions::default()).await?;
            }
            Ok(())
        })
        .await
}

fn ended_event(job: &JobRow) -> Option<BusinessEventInput> {
    if job.source.is_null() {
        return None;
    }
    let mut event = BusinessEventInput::new("records.bulk.ended", object(json!({ "jobId": job.id, "source": job.source })));
    event.record_kind = Some("bulk-job".to_owned());
    event.record_id = Some(job.id.clone());
    Some(event)
}

async fn still_allowed(records: &Records, tx: &Db, permissions: &dyn PermissionCheck, tenant: &TenantContext, job: &JobRow, (module, right): (&str, RoleAction)) -> Result<Option<String>, Error> {
    let surface = match tenant.principal.kind {
        PrincipalKind::User => Surface::Rest,
        PrincipalKind::Workflow => Surface::Workflow,
        _ => Surface::Mcp,
    };
    let request = |name: String, action: RoleAction| {
        let tool = CheckedTool { name, permission: Some(Right { module: module.to_owned(), action }), action_class: Some(ActionClass::Compensatable), ..CheckedTool::default() };
        let mut request = PermissionRequest::new(tenant.clone(), surface, tool);
        request.input = if job.kind_tool().is_none() { json!({ "kind": job.kind, "action": job.action }) } else { json!({ "action": job.action }) };
        request.started_with = job.listed_as();
        request.db = Some(tx.clone());
        request.queued = true;
        request
    };
    let refusal = |decision: PermissionDecision| match decision {
        PermissionDecision::Allow { .. } => None,
        PermissionDecision::ApprovalRequired { reason, .. } | PermissionDecision::Deny { reason, .. } => Some(reason),
    };
    let started = job.kind_tool().map_or_else(|| ("records.bulk.start".to_owned(), right), |outer| (outer.clone(), RoleAction::Edit));
    if let Some(refused) = refusal(permissions.check(&request(started.0, started.1)).await?) {
        return Ok(Some(refused));
    }
    let mut first = None;
    for tool in one_record_tools(records, &job.kind, &job.action) {
        match refusal(permissions.check(&request(tool, right)).await?) {
            None => return Ok(None),
            Some(refused) => first = first.or(Some(refused)),
        }
    }
    Ok(first)
}

#[derive(Default)]
struct Outcomes {
    order: Vec<(String, String, Option<String>)>,
    at: HashMap<String, usize>,
}

impl Outcomes {
    fn set(&mut self, id: &str, outcome: &str, reason: Option<String>) {
        match self.at.get(id) {
            Some(&i) => self.order[i] = (id.to_owned(), outcome.to_owned(), reason),
            None => {
                self.at.insert(id.to_owned(), self.order.len());
                self.order.push((id.to_owned(), outcome.to_owned(), reason));
            }
        }
    }

    fn to_json(&self) -> Value {
        Value::Array(self.order.iter().map(|(record_id, outcome, reason)| json!({ "record_id": record_id, "outcome": outcome, "reason": reason })).collect())
    }
}

async fn run_batch(records: &Arc<Records>, scanned: &JobRow) -> Result<bool, Error> {
    let mut tenant = starter_of(scanned)?;
    tenant.work = scanned.work();
    let place = scanned.place();
    let permissions = records.permissions();
    let (tenant_at, place, permissions) = (&tenant, &place, &*permissions);
    records
        .platform()
        .database
        .with_tenant(&tenant, &TxOptions::default(), |tx| async move {
            let tenant = tenant_at;
            let found = one(
                &tx,
                &format!(
                    "{JOB_ALONE} WHERE j.sub_account_id = $1 AND j.account_id = $2 AND j.id = $3
         AND (j.next_batch_at IS NULL OR j.next_batch_at <= $4)
       FOR UPDATE SKIP LOCKED"
                ),
                &with_place(place, [text(&scanned.id), text(iso_ms(records.now()))]),
            )
            .await?;
            let Some(job) = found.as_ref().map(JobRow::of) else { return Ok(false) };
            if !is_open(&job.status) || job.paused_at.is_some() {
                return Ok(false);
            }
            let limit = job.batch_size.map_or_else(String::new, |size| format!("LIMIT {size}"));
            let items: Vec<Item> = rows(
                &tx,
                &format!(
                    "SELECT position, record_id FROM bulk_job_items WHERE sub_account_id = $1 AND account_id = $2 AND job_id = $3 AND outcome = 'not-started'
       ORDER BY position {limit}"
                ),
                &with_place(place, [text(&job.id)]),
            )
            .await?
            .iter()
            .map(Item::of)
            .collect();
            let mut outcomes = Outcomes::default();
            let mut lines: Vec<ChangeLine> = Vec::new();
            let mut events: Vec<BusinessEventInput> = Vec::new();
            let (module, right) = right_of(&resolve_kind(&tx, place, &job.kind).await?.module, &job.action);
            let role_ok = if tenant.principal.kind == PrincipalKind::User || tenant.principal.on_behalf_of.is_some() { role_allows(&tx, place, tenant, &module, right).await? } else { true };
            let denied = if role_ok {
                still_allowed(records, &tx, permissions, tenant, &job, (&module, right)).await?.map(|refused| format!("Not done. {}", without_grant_id(&refused)))
            } else {
                Some(format!("Not done: whoever started this job may no longer {}.", right_in_words(&module, right.as_str())))
            };
            let allowed = denied.is_none();
            let ids: Vec<String> = items.iter().map(|i| i.record_id.clone()).collect();
            let stopped: Vec<String> = if allowed {
                ids.clone()
            } else {
                rows(&tx, "SELECT record_id FROM bulk_job_items WHERE sub_account_id = $1 AND account_id = $2 AND job_id = $3 AND outcome = 'not-started'", &with_place(place, [text(&job.id)]))
                    .await?
                    .iter()
                    .map(|row| row.string("record_id"))
                    .collect()
            };
            if denied.is_some() {
                for id in &stopped {
                    outcomes.set(id, "failed", denied.clone());
                }
            } else {
                lines.extend(apply(&tx, records, place, &job, &ids, &mut outcomes, &mut events, records.now()).await?);
            }
            tx.query(
                "UPDATE bulk_job_items i SET outcome = x.outcome, reason = x.reason FROM jsonb_to_recordset($4::jsonb) AS x(record_id uuid, outcome text, reason text)
       WHERE i.sub_account_id = $1 AND i.account_id = $2 AND i.job_id = $3 AND i.record_id = x.record_id",
                &with_place(place, [text(&job.id), Param::json(&outcomes.to_json())]),
            )
            .await?;
            let left = one(
                &tx,
                "SELECT count(*) AS n FROM bulk_job_items WHERE sub_account_id = $1 AND account_id = $2 AND job_id = $3 AND outcome = 'not-started'",
                &with_place(place, [text(&job.id)]),
            )
            .await?
            .and_then(|row| row.i64("n"))
            .unwrap_or(0);
            let more = allowed && left > 0;
            let next = if more { Some(records.now() + job.every_minutes.unwrap_or(0) * 60_000) } else { None };
            events.extend(followed_so_far(&tx, place, &job.id, &lines, !more).await?);
            tx.query(
                "UPDATE bulk_jobs SET status = $4, next_batch_at = $5, waiting_kind = $6, waiting_detail = $7, finished_at = CASE WHEN $4 = 'finished' THEN now() END, version = version + 1
       WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                &with_place(
                    place,
                    [
                        text(&job.id),
                        text(if more { "waiting" } else { "finished" }),
                        Param::from(next.map(iso_ms)),
                        Param::from(more.then_some("batch")),
                        Param::from(denied.or(next.map(|next| format!("The next batch goes at {}.", iso_ms(next))))),
                    ],
                ),
            )
            .await?;
            events.push(BusinessEventInput::new("records.bulk.batch", object(json!({ "jobId": job.id, "changed": lines.len(), "records": items.len() }))));
            events.extend(ended_event(&job).filter(|_| !more));
            append_action(
                &tx,
                tenant,
                &ActionInput { action: job.kind_tool().cloned().unwrap_or_else(|| "records.bulk.start".to_owned()), action_class: Some(ActionClass::Reversible), lines, events, ..ActionInput::default() },
                &AppendOptions::default(),
            )
            .await?;
            Ok(true)
        })
        .await
}

#[allow(clippy::too_many_arguments)]
async fn apply(tx: &Db, records: &Records, place: &Place, job: &JobRow, ids: &[String], outcomes: &mut Outcomes, events: &mut Vec<BusinessEventInput>, now: i64) -> Result<Vec<ChangeLine>, Error> {
    let action = &job.action;
    let action_type = str_at(action, "type").unwrap_or_default();
    let field = str_at(action, "field").unwrap_or_default();
    if action_type == "update" {
        if let Some(own) = hooks_of(&job.kind).and_then(|hooks| hooks.bulk.clone()) {
            if own.fields.iter().any(|f| f == field) {
                let done = (own.apply)(tx.clone(), place.clone(), ids.to_vec(), field.to_owned(), action.get("value").cloned().unwrap_or(Value::Null), now).await?;
                for (id, o) in done.outcomes {
                    outcomes.set(&id, &o.outcome, o.reason);
                }
                events.extend(done.events);
                return Ok(done.lines);
            }
        }
    }
    if (action_type == "update" && field == "ownerId") || action_type == "delete" {
        lock_owner_change(tx, place, ids).await?;
    }
    let found = find_records(tx, place, ids, true).await?;
    let mut lines: Vec<ChangeLine> = Vec::new();
    let change: Box<dyn Fn(SharedState) -> SharedState + Send + Sync> = match action_type {
        "tags.add" => {
            let names = tag_names(&strings(action.get("tags")), "tags")?;
            let mut made: Vec<ChangeLine> = Vec::new();
            let tags = ensure_tags(tx, place, &names, &mut |tag: &TagRow| {
                made.push(ChangeLine::new("tag", &tag.id, None, Some(object(json!({ "id": tag.id, "name": tag.name, "color": null, "category": null, "deletedAt": null }))), None, tag.version));
            })
            .await?;
            lines.extend(made);
            let added: Vec<String> = tags.iter().map(|t| t.id.clone()).collect();
            Box::new(move |s: SharedState| {
                let tag_ids = s.tag_ids.into_iter().chain(added.iter().cloned()).collect::<IndexSet<_>>().into_iter().collect();
                SharedState { tag_ids, ..s }
            })
        }
        "tags.remove" => {
            let names = tag_names(&strings(action.get("tags")), "tags")?;
            let gone: HashSet<String> = tags_called(tx, place, &names).await?.values().map(|t| t.id.clone()).collect();
            Box::new(move |s: SharedState| {
                let tag_ids = s.tag_ids.iter().filter(|t| !gone.contains(*t)).cloned().collect();
                SharedState { tag_ids, ..s }
            })
        }
        "delete" => {
            let at = iso_ms(database_now(tx).await?);
            Box::new(move |s: SharedState| {
                let deleted_at = s.deleted_at.clone().or_else(|| Some(at.clone()));
                SharedState { deleted_at, ..s }
            })
        }
        "update" => {
            let made: Result<Box<dyn Fn(SharedState) -> SharedState + Send + Sync>, Error> = async {
                if field == "ownerId" {
                    let owner_id = checked_owner(tx, place, action.get("value")).await?;
                    return Ok(Box::new(move |s: SharedState| SharedState { owner_id: owner_id.clone(), ..s }) as Box<dyn Fn(SharedState) -> SharedState + Send + Sync>);
                }
                let defs = records.defs(tx, place, &job.kind).await?;
                let Some(def) = defs.into_iter().find(|d| d.key == field) else { return Err(invalid("action.field", format!("The field {field} was deleted.")).into()) };
                let value = checked_field(tx, place, &def, action.get("value")).await?;
                let def_id = def.id.clone();
                Ok(Box::new(move |s: SharedState| {
                    let mut fields = s.fields.clone();
                    if value.is_null() {
                        fields.remove(&def_id);
                    } else {
                        fields.insert(def_id.clone(), value.clone());
                    }
                    SharedState { fields, ..s }
                }) as Box<dyn Fn(SharedState) -> SharedState + Send + Sync>)
            }
            .await;
            match made {
                Ok(change) => change,
                Err(Error::Tool(error)) if error.code == ErrorCode::InvalidInput => {
                    for id in ids {
                        outcomes.set(id, "failed", Some(error.message.clone()));
                    }
                    return Ok(lines);
                }
                Err(error) => return Err(error),
            }
        }
        other => {
            for id in ids {
                outcomes.set(id, "failed", Some(format!("{other} is not done by bulk jobs.")));
            }
            return Ok(lines);
        }
    };
    let ahead: HashSet<String> = if action_type == "delete" { ahead_of(tx, place, ids, now).await?.into_iter().map(|a| a.record_id).collect() } else { HashSet::new() };
    let mut changes: Vec<StateChange> = Vec::new();
    for id in ids {
        if ahead.contains(id) {
            outcomes.set(id, "skipped", Some(KEPT_AHEAD.to_owned()));
            continue;
        }
        let Some(record) = found.get(id) else {
            outcomes.set(id, "failed", Some("The Record is gone.".to_owned()));
            continue;
        };
        if record.deleted_at.is_some() && action_type != "delete" {
            outcomes.set(id, "skipped", Some("The Record is in the trash.".to_owned()));
            continue;
        }
        changes.push(StateChange { record: record.clone(), next: change(state_of(&record.shared())) });
    }
    let defs_of = Records::defs_of(tx, place);
    let saved = save_states(tx, place, &changes, &defs_of, SaveOptions::default()).await?;
    let changed_ids: HashSet<&str> = saved.iter().map(|l| l.record_id.as_str()).collect();
    for c in &changes {
        if changed_ids.contains(c.record.id.as_str()) {
            outcomes.set(&c.record.id, "done", None);
        } else {
            outcomes.set(&c.record.id, "skipped", Some("Nothing to change.".to_owned()));
        }
    }
    lines.extend(saved);
    Ok(lines)
}
