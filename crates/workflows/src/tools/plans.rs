// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::context::{CallResult, Ctx};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::kit::{app_link, is_app_page, without_secrets_of};
use madops_base::record::Place;
use madops_base::record::access::user_in_sub_account;
use madops_base::record::fields::{LoadFields, hidden_keys, load_fields};
use madops_base::record::kinds::{kind_spec, standard_values};
use madops_base::record::state::find_records;
use madops_base::shared::email::is_email;
use madops_base::shared::local_time::{add_days, date_of, instant_at, local_date};
use madops_base::tool::{BoxFuture, RoleAction, Tool};
use madops_base::z::{js_trim, number_string};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::catalogue::{CONTACT_FIELDS, SENDING_KINDS, step_tools};
use crate::definition::{merge_fields, render, render_deep};
use crate::enrollments::{EnrollmentRow, end_enrollments, enrollments_here};
use crate::js::{Obj, string as js_string};
use crate::program::{Pinned, SEND_BRANCH, pays_wallet, waits_for_send};
use crate::publishing::EMAIL_TEMPLATE_PIN;
use crate::store::db_of;
use crate::timed::timed_now;
use crate::tools::acting::{
    Booking, BookingStart, Done, GIVEN_TIME_FORMS, Refused, TRIGGER_BOOKING_NO_CONTACT, TRIGGER_BOOKING_NONE, act, booking_start, data_of, first_stage_of, opportunity_call,
    opportunity_id_of, plain, tool_input_of, trigger_booking, visitor_keys_in_input, wallet_wait,
};
use crate::tools::common::catalogue;
use crate::tools::steps::{Untrusted, Values, window_zone};

#[derive(Clone)]
pub struct StepCall {
    pub tool: String,
    pub input: Value,
    pub after: Option<Arc<dyn Fn(&[Value]) -> Value + Send + Sync>>,
    pub key: String,
    pub visitor_keys: Option<Vec<String>>,
    pub kept: Option<Arc<dyn Fn(&Value) -> Value + Send + Sync>>,
}

pub type PlanDone = Arc<dyn Fn(Vec<Value>) -> BoxFuture<Result<Done, Error>> + Send + Sync>;

#[derive(Clone)]
pub enum Plan {
    Skip(String),
    Calls { calls: Vec<StepCall>, removes: Option<i64>, done: Option<PlanDone> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlanRow {
    pub id: String,
    pub workflow_id: String,
    pub record_id: Option<String>,
    pub record_kind: Option<String>,
    pub sub_account_id: String,
    pub account_id: String,
}

impl PlanRow {
    pub fn of(row: &EnrollmentRow) -> PlanRow {
        PlanRow {
            id: row.id.clone(),
            workflow_id: row.workflow_id.clone(),
            record_id: row.record_id.clone(),
            record_kind: row.record_kind.clone(),
            sub_account_id: row.sub_account_id.clone(),
            account_id: row.account_id.clone(),
        }
    }

    fn place(&self) -> Place {
        Place { sub_account_id: self.sub_account_id.clone(), account_id: self.account_id.clone() }
    }
}

#[derive(Clone)]
pub struct Planning {
    pub ctx: Ctx,
    pub record: Obj,
    pub values: Values,
    pub untrusted: Untrusted,
    pub facts: Obj,
    pub row: PlanRow,
    pub pinned: Arc<Pinned>,
}

pub type FoundOpportunity = Value;

fn s<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn id_of(step: &Value) -> String {
    s(step, "id").unwrap_or("").to_owned()
}

fn next_of(step: &Value) -> Option<String> {
    s(step, "next").map(str::to_owned)
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

fn obj(pairs: Vec<(&str, Option<Value>)>) -> Value {
    let mut out = Map::new();
    for (key, value) in pairs {
        if let Some(value) = value {
            out.insert(key.to_owned(), value);
        }
    }
    Value::Object(out)
}

fn call(tool: &str, input: Value, key: String) -> StepCall {
    StepCall { tool: tool.to_owned(), input, after: None, key, visitor_keys: None, kept: None }
}

fn calls(list: Vec<StepCall>) -> Plan {
    Plan::Calls { calls: list, removes: None, done: None }
}

fn skip(reason: &str) -> Plan {
    Plan::Skip(reason.to_owned())
}

fn done_now(f: impl Fn(Vec<Value>) -> Done + Send + Sync + 'static) -> PlanDone {
    Arc::new(move |answers| {
        let done = f(answers);
        Box::pin(async move { Ok(done) })
    })
}

pub fn one_or_all(mut list: Vec<Value>) -> Value {
    if list.len() == 1 { list.remove(0) } else { Value::Array(list) }
}

fn nth(step_id: &str, n: usize) -> String {
    if n == 0 { step_id.to_owned() } else { format!("{step_id}.{n}") }
}

fn contact_of(row: &PlanRow) -> Option<String> {
    if row.record_kind.as_deref() == Some("contact") { row.record_id.clone() } else { None }
}

fn render_text(p: &Planning, text: &str) -> String {
    render(text, &*p.values, false)
}

const TRIGGER_BOOKING: &str = "trigger.bookingId";

const TEXT_FIELDS: [&str; 9] = ["firstName", "lastName", "email", "phone", "type", "city", "companyName", "timeZone", "source"];

const MOST_REMOVED: i64 = 100;
const MOST_CONVERSATIONS: i64 = 50;

pub const SENDING_TOOLS: [&str; 6] = ["conversations.send", "email.send", "calls.start", "voicemail-drops.send", "review-requests.send", "live-ai-agents.outbound.start"];

pub const MESSAGE_SKIPS: [&str; 3] = ["blocked", "failed", "cancelled"];

pub const NO_OWNER: &str = "The Record has no owner to give the Task to.";

pub async fn plan_of(p: &Planning, step: &Value) -> Result<Option<Plan>, Error> {
    let kind = s(step, "kind").unwrap_or("");
    let plan = match kind {
        "tags" => tags_plan(p, step).await?,
        "offer-access" => offer_access_plan(p, step),
        "badge" => badge_plan(p, step),
        "channel-access" => channel_access_plan(p, step),
        "affiliate" => affiliate_plan(p, step).await?,
        "note" => note_plan(p, step).await?,
        "tool" => tool_plan(p, step).await?,
        "send" => send_plan(p, step).await?,
        "task" | "manual-action" | "assign" | "book-appointment" | "appointment-status" | "invoice" => action_plan(p, step).await?,
        "opportunity" => {
            if s(step, "action") == Some("remove") {
                remove_opportunities(p, step).await?
            } else {
                action_plan(p, step).await?
            }
        }
        "update" => update_plan(p, step).await?,
        "delete" => delete_plan(p, step).await?,
        "conversation" => conversation_plan(p, step).await?,
        "log-call" => log_call_plan(p, step).await?,
        "voicemail-drop" | "review-request" => own_tool_plan(p, step),
        _ => return Ok(None),
    };
    Ok(Some(plan))
}

async fn tags_plan(p: &Planning, step: &Value) -> Result<Plan, Error> {
    let targets = targets_of(&p.ctx, &p.row, step.get("target")).await?;
    if targets.is_empty() {
        return Ok(skip("There is no linked Record to tag."));
    }
    let tool = if s(step, "action") == Some("add") { "records.tags.add" } else { "records.tags.remove" };
    let tags: Vec<String> = crate::js::strings(step.get("tags")).iter().map(|t| render_text(p, t)).collect();
    let step_id = id_of(step);
    Ok(calls(targets.iter().enumerate().map(|(n, (id, _))| call(tool, json!({ "recordId": id, "tags": tags }), format!("{step_id}.{n}"))).collect()))
}

fn offer_access_plan(p: &Planning, step: &Value) -> Plan {
    let Some(contact_id) = contact_of(&p.row) else { return skip("Offer access is given to a Contact, and this run has none.") };
    let tool = if s(step, "action") == Some("grant") { "memberships.entitlements.grant" } else { "memberships.entitlements.revoke" };
    let input = obj(vec![("offerId", step.get("offerId").cloned()), ("contactIds", Some(json!([contact_id])))]);
    calls(vec![call(tool, input, format!("{}.0", id_of(step)))])
}

fn badge_plan(p: &Planning, step: &Value) -> Plan {
    let Some(contact_id) = contact_of(&p.row) else { return skip("A badge is awarded to a Contact, and this run has none.") };
    let badge = step.get("badgeId").cloned();
    let (tool, input) = if s(step, "action") == Some("award") {
        ("memberships.badges.award", obj(vec![("badgeId", badge), ("contactIds", Some(json!([contact_id])))]))
    } else {
        ("memberships.badges.revoke", obj(vec![("badgeId", badge), ("contactId", Some(json!(contact_id)))]))
    };
    calls(vec![call(tool, input, format!("{}.0", id_of(step)))])
}

fn channel_access_plan(p: &Planning, step: &Value) -> Plan {
    let Some(contact_id) = contact_of(&p.row) else { return skip("Private channel access is given to a Contact, and this run has none.") };
    let tool = if s(step, "action") == Some("grant") { "memberships.channels.access.grant" } else { "memberships.channels.access.revoke" };
    let input = obj(vec![("channelId", step.get("channelId").cloned()), ("contactId", Some(json!(contact_id)))]);
    let next = next_of(step);
    let shown = input.clone();
    let done = done_now(move |answers| {
        let output = answers.into_iter().next().unwrap_or(Value::Null);
        let said = output.get("message").and_then(Value::as_str).filter(|m| !m.is_empty()).map(str::to_owned);
        Done { input: shown.clone(), output, ..plain(next.as_deref(), "done", said) }
    });
    Plan::Calls { calls: vec![call(tool, input, format!("{}.0", id_of(step)))], removes: None, done: Some(done) }
}

async fn affiliate_plan(p: &Planning, step: &Value) -> Result<Plan, Error> {
    let Some(contact_id) = contact_of(&p.row) else { return Ok(skip("An affiliate step acts on a Contact, and this run has none.")) };
    let step_id = id_of(step);
    let one = |tool: &str, input: Value| calls(vec![call(tool, input, format!("{step_id}.0"))]);
    let action = s(step, "action").unwrap_or("");
    if action == "add" {
        return Ok(one("affiliates.create", obj(vec![("programId", step.get("campaignId").cloned()), ("contactId", Some(json!(contact_id)))])));
    }
    if action == "record-sale" {
        let Some(amount) = step.get("amount") else { return Ok(skip("The step names no sale amount to record.")) };
        return Ok(one("affiliates.sales.add", json!({ "contactId": contact_id, "amount": amount })));
    }
    let filled = |key: &str| match s(step, key) {
        None => String::new(),
        Some(text) => js_trim(&render_text(p, text)).to_owned(),
    };
    if action == "refer" {
        let affiliate_id = filled("affiliateId");
        if affiliate_id.is_empty() {
            return Ok(skip("The step names no affiliate to refer the Contact to."));
        }
        return Ok(one("affiliates.referrals.record", json!({ "affiliateId": affiliate_id, "contactId": contact_id })));
    }
    let find = obj(vec![("programId", step.get("campaignId").cloned()), ("contactId", Some(json!(contact_id)))]);
    let found = act(&p.ctx, "affiliates.list", find, &format!("{step_id}.find"), None, None).await?;
    let affiliate = found.get("affiliates").and_then(Value::as_array).and_then(|list| list.iter().find(|a| s(a, "status") != Some("removed")).cloned());
    let Some(affiliate) = affiliate else { return Ok(skip("The Contact is not an affiliate in this program.")) };
    let affiliate_id = affiliate.get("id").cloned();
    if action == "update" {
        let coupon = filled("coupon");
        let payout_email = filled("payoutEmail");
        let mut input = Map::new();
        if let Some(id) = &affiliate_id {
            input.insert("id".into(), id.clone());
        }
        if let Some(status) = step.get("status") {
            input.insert("status".into(), status.clone());
        }
        if !coupon.is_empty() {
            input.insert("coupon".into(), json!(coupon));
        }
        if !payout_email.is_empty() {
            input.insert("payoutEmail".into(), json!(payout_email));
        }
        let keys = input.len() + usize::from(affiliate_id.is_none());
        if keys == 1 {
            return Ok(skip("An update step names nothing to change, so the affiliate was left as they are."));
        }
        return Ok(one("affiliates.update", Value::Object(input)));
    }
    Ok(one("affiliates.remove", obj(vec![("id", affiliate_id)])))
}

async fn note_plan(p: &Planning, step: &Value) -> Result<Plan, Error> {
    let targets = targets_of(&p.ctx, &p.row, step.get("target")).await?;
    if targets.is_empty() {
        return Ok(skip("There is no linked Record to add the note to."));
    }
    let ids: Vec<&String> = targets.iter().map(|(id, _)| id).collect();
    let body = render_text(p, s(step, "body").unwrap_or(""));
    Ok(calls(vec![call("records.notes.create", json!({ "recordIds": ids, "body": body }), format!("{}.0", id_of(step)))]))
}

fn find_tool(name: &str) -> Option<Arc<Tool>> {
    catalogue().into_iter().find(|t| t.name == name)
}

async fn tool_plan(p: &Planning, step: &Value) -> Result<Plan, Error> {
    let raw = step.get("input").cloned().unwrap_or(Value::Null);
    if merge_fields(&raw).iter().any(|name| js_trim(name.split('|').next().unwrap_or("")) == TRIGGER_BOOKING) {
        let named = trigger_booking(
            &p.ctx,
            p.row.record_kind.as_deref(),
            p.row.record_id.as_deref(),
            (p.values)(TRIGGER_BOOKING, None).as_ref(),
            "This Enrollment did not start from an appointment, so the step had no appointment to act on.",
            "A step on the run's appointment acts for a Contact, and this run has none.",
        )
        .await?;
        if let Booking::Skip(reason) = named {
            return Ok(Plan::Skip(reason));
        }
    }
    let tool_name = s(step, "tool").unwrap_or("").to_owned();
    let called = find_tool(&tool_name);
    let empty = Obj::new();
    let raw_obj = raw.as_object().unwrap_or(&empty);
    let rendered = tool_input_of(called.as_deref(), raw_obj, render_deep(&raw, &*p.values));
    let input = match rendered {
        Value::Object(mut map) if SENDING_TOOLS.contains(&tool_name.as_str()) && !p.pinned.type_.is_empty() => {
            map.insert("purpose".into(), json!(p.pinned.type_));
            Value::Object(map)
        }
        other => other,
    };
    let visitor_keys = if tool_name == "contacts.update" { visitor_keys_in_input(raw_obj, &input, &*p.untrusted) } else { Vec::new() };
    let kept_tool = called.clone();
    let kept: Arc<dyn Fn(&Value) -> Value + Send + Sync> = Arc::new(move |answer| match &kept_tool {
        None => answer.clone(),
        Some(tool) => without_secrets_of(tool, answer),
    });
    let removes = if called.as_ref().is_some_and(|t| t.permission.action == RoleAction::Delete) { 1 } else { 0 };
    let ctx = p.ctx.clone();
    let next = next_of(step);
    let shown = input.clone();
    let done: PlanDone = Arc::new(move |answers| {
        let ctx = ctx.clone();
        let next = next.clone();
        let shown = shown.clone();
        let tool_name = tool_name.clone();
        Box::pin(async move {
            let output = answers.into_iter().next().unwrap_or(Value::Null);
            let output = whole_links(&ctx, &tool_name, output).await?;
            Ok(Done { input: shown, output, ..plain(next.as_deref(), "done", None) })
        })
    });
    let step_call = StepCall { visitor_keys: Some(visitor_keys), kept: Some(kept), ..call(s(step, "tool").unwrap_or(""), input, format!("{}.0", id_of(step))) };
    Ok(Plan::Calls { calls: vec![step_call], removes: Some(removes), done: Some(done) })
}

struct Fields(Vec<(String, Option<Value>)>);

impl Fields {
    fn set(&mut self, key: &str, value: Option<Value>) {
        match self.0.iter_mut().find(|(k, _)| k == key) {
            Some(slot) => slot.1 = value,
            None => self.0.push((key.to_owned(), value)),
        }
    }

    fn value(&self) -> Value {
        let mut out = Map::new();
        for (key, value) in &self.0 {
            if let Some(value) = value {
                out.insert(key.clone(), value.clone());
            }
        }
        Value::Object(out)
    }
}

async fn update_plan(p: &Planning, step: &Value) -> Result<Plan, Error> {
    let changes: Vec<Value> = step.get("changes").and_then(Value::as_array).cloned().unwrap_or_default();
    if let Some((field, from)) = hidden_copy(&p.ctx, &p.row, &changes).await? {
        return Ok(Plan::Skip(format!(
            "The publisher's Role does not allow seeing the hidden field \"{from}\", so this step cannot copy it into \"{field}\". Someone whose Role sees it must publish the workflow again."
        )));
    }
    let mut set = Fields(Vec::new());
    let mut visitor_keys: Vec<String> = Vec::new();
    for change in &changes {
        let op = s(change, "op").unwrap_or("");
        let field = s(change, "field").unwrap_or("").to_owned();
        let from = js_string(change.get("from"));
        let value: Option<Value> = if op == "clear" {
            Some(Value::Null)
        } else if op == "copy" && truthy(change.get("from")) {
            Some((p.values)(&format!("record.{from}"), None).filter(|v| !v.is_null()).unwrap_or(Value::Null))
        } else {
            change.get("value").map(|v| render_deep(v, &*p.values))
        };
        let key = if CONTACT_FIELDS.contains(&field.as_str()) { field.clone() } else { format!("fields.{field}") };
        let derived = if op == "copy" { (p.untrusted)(&format!("record.{from}")) } else { op != "clear" && merge_fields(change.get("value").unwrap_or(&Value::Null)).iter().any(|n| (p.untrusted)(n)) };
        if !derived {
            visitor_keys.retain(|k| *k != key);
        } else if !visitor_keys.contains(&key) {
            visitor_keys.push(key);
        }
        let value = match value {
            Some(Value::Number(n)) if TEXT_FIELDS.contains(&field.as_str()) => Some(json!(number_string(n.as_f64().unwrap_or(f64::NAN)))),
            Some(Value::Bool(b)) if TEXT_FIELDS.contains(&field.as_str()) => Some(json!(b.to_string())),
            other => other,
        };
        set.set(&field, value);
    }
    let targets = targets_of(&p.ctx, &p.row, step.get("target")).await?;
    if targets.is_empty() {
        return Ok(skip("There is no linked Record to update."));
    }
    let step_id = id_of(step);
    let mut list: Vec<StepCall> = Vec::new();
    let mut add = |tool: &str, input: Value| {
        let key = if list.is_empty() { step_id.clone() } else { format!("{step_id}.{}", list.len() + 1) };
        let mut one = call(tool, input, key);
        if tool == "contacts.update" {
            one.visitor_keys = Some(visitor_keys.clone());
        }
        list.push(one);
    };
    for (id, kind) in &targets {
        if kind != "contact" {
            add("records.update", json!({ "kind": kind, "id": id, "fields": set.value() }));
            continue;
        }
        let mut input = Fields(vec![("id".to_owned(), Some(json!(id)))]);
        let mut fields = Fields(Vec::new());
        let mut dnd: Vec<Value> = Vec::new();
        for (field, value) in &set.0 {
            let on = matches!(value, Some(Value::Bool(true))) || value.as_ref().and_then(Value::as_str) == Some("true");
            if field == "dnd" || field == "dnd.all" {
                dnd.push(json!({ "channels": "all", "on": on }));
            } else if let Some(channel) = field.strip_prefix("dnd.") {
                dnd.push(json!({ "channels": [channel], "on": on }));
            } else if CONTACT_FIELDS.contains(&field.as_str()) {
                input.set(field, value.clone());
            } else {
                fields.set(field, value.clone());
            }
        }
        if !fields.0.is_empty() {
            input.set("fields", Some(fields.value()));
        }
        if input.0.len() > 1 {
            add("contacts.update", input.value());
        }
        for d in dnd {
            let mut one = Map::new();
            one.insert("id".into(), json!(id));
            if let Value::Object(d) = d {
                one.extend(d);
            }
            add("contacts.dnd.set", Value::Object(one));
        }
    }
    let next = next_of(step);
    let shown = if list.len() == 1 { list[0].input.clone() } else { Value::Array(list.iter().map(|c| json!({ "tool": c.tool, "input": c.input })).collect()) };
    let done = done_now(move |answers| Done { input: shown.clone(), output: one_or_all(answers), ..plain(next.as_deref(), "done", None) });
    Ok(Plan::Calls { calls: list, removes: None, done: Some(done) })
}

async fn delete_plan(p: &Planning, step: &Value) -> Result<Plan, Error> {
    let targets = targets_of(&p.ctx, &p.row, step.get("target")).await?;
    if targets.is_empty() {
        return Ok(skip("There is no linked Record to delete."));
    }
    let db = db_of(&p.ctx)?;
    let ids: Vec<String> = targets.iter().map(|(id, _)| id.clone()).collect();
    let found = find_records(db, &p.row.place(), &ids, false).await?;
    let live: Vec<(String, String)> = targets.into_iter().filter(|(id, _)| found.get(id).is_some_and(|r| r.deleted_at.is_none())).collect();
    if live.is_empty() {
        return Ok(skip("The Record is already in the trash."));
    }
    let step_id = id_of(step);
    let list: Vec<StepCall> = live
        .iter()
        .enumerate()
        .map(|(n, (id, kind))| {
            if kind == "contact" {
                call("contacts.delete", json!({ "id": id }), nth(&step_id, n))
            } else {
                call("records.delete", json!({ "kind": kind, "id": id }), nth(&step_id, n))
            }
        })
        .collect();
    let removes = live.len() as i64;
    let ctx = p.ctx.clone();
    let row = p.row.clone();
    let next = next_of(step);
    let done: PlanDone = Arc::new(move |answers| {
        let ctx = ctx.clone();
        let row = row.clone();
        let next = next.clone();
        let live = live.clone();
        Box::pin(async move {
            let db = db_of(&ctx)?;
            let live_ids: Vec<String> = live.iter().map(|(id, _)| id.clone()).collect();
            let others = enrollments_here(
                db,
                "e.account_id = $1 AND e.record_id = ANY ($2::uuid[]) AND e.id <> $3 AND e.status = 'active' AND NOT e.test",
                &[Param::from(&row.account_id), Param::array(&live_ids), Param::from(&row.id)],
                false,
                None,
            )
            .await?;
            end_enrollments(&ctx, &others, "record deleted").await?;
            let input = Value::Array(live.iter().map(|(id, kind)| json!({ "id": id, "kind": kind })).collect());
            Ok(Done { input, output: one_or_all(answers), ..plain(next.as_deref(), "done", None) })
        })
    });
    Ok(Plan::Calls { calls: list, removes: Some(removes), done: Some(done) })
}

async fn conversation_plan(p: &Planning, step: &Value) -> Result<Plan, Error> {
    let Some(contact_id) = step_contact(&p.ctx, &p.row).await? else {
        return Ok(skip("A conversation step changes a Contact's conversations, and this run has none."));
    };
    let listed = data_of(p.ctx.tools().call("conversations.list", json!({ "filter": { "contactId": contact_id }, "limit": MOST_CONVERSATIONS })).await?)?;
    let ids: Vec<Value> = listed.get("conversations").and_then(Value::as_array).map(|l| l.iter().map(|c| c.get("id").cloned().unwrap_or(Value::Null)).collect()).unwrap_or_default();
    let next = next_of(step);
    if ids.is_empty() {
        let done = done_now(move |_| plain(next.as_deref(), "done", Some("The Contact has no conversation yet, so none was changed.".to_owned())));
        return Ok(Plan::Calls { calls: Vec::new(), removes: None, done: Some(done) });
    }
    let action = s(step, "action").unwrap_or("");
    let step_id = id_of(step);
    if action == "mark-read" || action == "mark-unread" {
        return Ok(calls(vec![call(&format!("conversations.{action}"), json!({ "ids": ids }), step_id)]));
    }
    let change = match action {
        "close" => json!({ "status": "closed" }),
        "reopen" => json!({ "status": "open" }),
        _ => json!({ "starred": action == "star" }),
    };
    let with = |first: (&str, Value)| {
        let mut out = Map::new();
        out.insert(first.0.to_owned(), first.1);
        if let Value::Object(change) = &change {
            out.extend(change.clone());
        }
        Value::Object(out)
    };
    let shown = with(("ids", Value::Array(ids.clone())));
    let list: Vec<StepCall> = ids.iter().enumerate().map(|(n, id)| call("conversations.update", with(("id", id.clone())), nth(&step_id, n))).collect();
    let done = done_now(move |answers| Done { input: shown.clone(), output: one_or_all(answers), ..plain(next.as_deref(), "done", None) });
    Ok(Plan::Calls { calls: list, removes: None, done: Some(done) })
}

async fn log_call_plan(p: &Planning, step: &Value) -> Result<Plan, Error> {
    let Some(contact_id) = step_contact(&p.ctx, &p.row).await? else { return Ok(skip("A call is logged on a Contact, and this run has none.")) };
    let filled = |key: &str| match s(step, key) {
        None => String::new(),
        Some(text) => js_trim(&render_text(p, text)).to_owned(),
    };
    let said = filled("at");
    let mut at = p.ctx.now();
    if !said.is_empty() {
        match booking_start(&said) {
            BookingStart::Problem(problem) => {
                let problem = if problem.ends_with(GIVEN_TIME_FORMS) {
                    format!("(\"{said}\") is not a date and time in the workflow's zone (2026-12-01 14:00, or 12/01/2026 2:00 PM) or an instant with its zone (2026-12-01T14:00:00Z)")
                } else {
                    problem
                };
                return Ok(Plan::Skip(format!("The call's time {problem}, so the call was not logged.")));
            }
            BookingStart::Start(start) => at = madops_base::js::date_parse(&start).unwrap_or(at),
            BookingStart::Local { date, time } => {
                let date = local_date(&date).map_err(|e| Error::other(e.to_string()))?;
                at = instant_at(&date, &time, &window_zone(&p.ctx, &p.record, &p.pinned).await?);
            }
        }
    }
    let length = match step.get("durationSeconds") {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        _ => {
            let text = filled("durationSeconds");
            madops_base::z::string_to_number(if text.is_empty() { "0" } else { &text })
        }
    };
    if !length.is_finite() || length < 0.0 {
        return Ok(skip("The call's length is not a number of seconds, so the call was not logged."));
    }
    let number = filled("number");
    let outcome = filled("outcome");
    let note = filled("note");
    let nonempty = |text: String| if text.is_empty() { None } else { Some(json!(text)) };
    let input = obj(vec![
        ("contactId", Some(json!(contact_id))),
        ("direction", step.get("direction").cloned()),
        ("number", nonempty(number)),
        ("at", Some(json!(iso_ms(at)))),
        ("durationSeconds", Some(crate::js::num_value(length.round()))),
        ("outcome", nonempty(outcome)),
        ("note", nonempty(note)),
    ]);
    Ok(calls(vec![call("calls.log", input, id_of(step))]))
}

const OWN_SKIPS: [&str; 6] = ["id", "kind", "name", "disabled", "next", "branches"];

fn own_tool_plan(p: &Planning, step: &Value) -> Plan {
    let row = &p.row;
    let kind = s(step, "kind").unwrap_or("");
    let Some(tool) = step_tools(kind).and_then(|tools| tools.first()).copied().filter(|t| !t.is_empty()) else {
        return Plan::Skip(format!("A {kind} step does not run here yet; the Enrollment went on."));
    };
    let own: Map<String, Value> = step.as_object().map(|o| o.iter().filter(|(key, _)| !OWN_SKIPS.contains(&key.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
    let mut offered = match render_deep(&Value::Object(own), &*p.values) {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    if let Some(record_id) = &row.record_id {
        offered.insert("recordId".into(), json!(record_id));
    }
    if row.record_kind.as_deref() == Some("contact")
        && let Some(record_id) = &row.record_id
    {
        offered.insert("contactId".into(), json!(record_id));
    }
    if SENDING_KINDS.contains(&kind) {
        offered.insert("purpose".into(), json!(if p.pinned.type_.is_empty() { "marketing" } else { p.pinned.type_.as_str() }));
    }
    let takes = find_tool(tool).filter(|t| t.input.shape().is_some());
    let input = match takes {
        Some(takes) => Value::Object(offered.into_iter().filter(|(key, _)| takes.input.field(key).is_some()).collect()),
        None => Value::Object(offered),
    };
    let branches: Vec<Value> = step.get("branches").and_then(Value::as_array).cloned().unwrap_or_default();
    let has_branches = step.get("branches").and_then(Value::as_array).is_some_and(|b| !b.is_empty());
    let next = next_of(step);
    let key = format!("{}.0", id_of(step));
    let step = step.clone();
    let shown = input.clone();
    let done = done_now(move |answers| {
        let output = answers.into_iter().next().unwrap_or(Value::Null);
        let step_id = s(&step, "id").unwrap_or("");
        if let Some(unsent) = not_acted(&output) {
            if unsent.wallet && pays_wallet(&step) {
                return wallet_wait(step_id, &unsent.reason, timed_now());
            }
            return Done { input: shown.clone(), output, stops: if has_branches { Some(true) } else { None }, ..plain(next.as_deref(), "skipped", Some(unsent.reason)) };
        }
        if waits_for_send(&step) && s(&output, "status") == Some("queued") && output.get("awaitingReport") == Some(&Value::Bool(true)) {
            if let Some(message_id) = s(&output, "messageId").map(str::to_owned) {
                return Done {
                    input: shown.clone(),
                    output,
                    message_id: Some(message_id),
                    next: Some(step_id.to_owned()),
                    engine_branch: Some(SEND_BRANCH.sending.to_owned()),
                    ..plain(next.as_deref(), "waiting", Some("Waiting for the carrier to say whether it left the recording.".to_owned()))
                };
            }
        }
        match branches.first() {
            Some(first) => Done {
                input: shown.clone(),
                output,
                branch: s(first, "id").map(str::to_owned),
                next: s(first, "next").map(str::to_owned),
                ..plain(next.as_deref(), "branched", None)
            },
            None => Done { input: shown.clone(), output, ..plain(next.as_deref(), "done", None) },
        }
    });
    Plan::Calls { calls: vec![call(tool, input, key)], removes: None, done: Some(done) }
}

pub struct NotActed {
    pub reason: String,
    pub wallet: bool,
}

const WALLET_BLOCKS: [&str; 3] = ["wallet-empty", "daily_cap", "monthly_cap"];

pub fn not_acted(output: &Value) -> Option<NotActed> {
    let o = output.as_object()?;
    let status = o.get("status").and_then(Value::as_str);
    let status = status.filter(|s| matches!(*s, "blocked" | "failed" | "skipped"))?;
    let reason = match o.get("statusDetail").and_then(Value::as_str).filter(|d| !d.is_empty()) {
        Some(detail) => detail.to_owned(),
        None => format!("It was {status}."),
    };
    let wallet = status == "blocked" && o.get("blockedReason").and_then(Value::as_str).is_some_and(|r| WALLET_BLOCKS.contains(&r));
    Some(NotActed { reason, wallet })
}

fn page_paths(tool: &str) -> Option<&'static [&'static str]> {
    if tool == "calendars.links.create" { Some(&["url"]) } else { None }
}

async fn whole_links(ctx: &Ctx, tool: &str, output: Value) -> Result<Value, Error> {
    let Some(fields) = page_paths(tool) else { return Ok(output) };
    let Value::Object(answer) = &output else { return Ok(output) };
    let paths: Vec<(&str, String)> = fields
        .iter()
        .filter_map(|field| answer.get(*field).and_then(Value::as_str).filter(|path| path.starts_with('/') && is_app_page(path)).map(|path| (*field, path.to_owned())))
        .collect();
    if paths.is_empty() {
        return Ok(output);
    }
    let theme = ctx.tools().call("brands.theme.get", json!({})).await?;
    let host = match theme {
        CallResult::Ok { data, .. } => data.get("appHost").and_then(Value::as_str).map(str::to_owned),
        CallResult::Err(_) => None,
    };
    let Some(host) = host.filter(|h| !h.is_empty()) else { return Ok(output) };
    let mut out = answer.clone();
    for (field, path) in paths {
        out.insert(field.to_owned(), json!(app_link(&host, &path)?));
    }
    Ok(Value::Object(out))
}

async fn record_contact(ctx: &Ctx, row: &PlanRow) -> Result<Option<String>, Error> {
    let (Some(kind), Some(id)) = (&row.record_kind, &row.record_id) else { return Ok(None) };
    if !kind_spec(kind).columns.iter().any(|(name, _)| name == "contactId") {
        return Ok(None);
    }
    let found = standard_values(db_of(ctx)?, &row.place(), kind, std::slice::from_ref(id), &["contactId".to_owned()], false).await?;
    let contact = found.get(id).and_then(|values| values.get("contactId")).and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_owned);
    Ok(contact)
}

static CONTROLS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{Cc}+").expect("control characters"));

fn one_line(value: &str) -> String {
    CONTROLS.replace_all(value, " ").into_owned()
}

async fn send_plan(p: &Planning, step: &Value) -> Result<Plan, Error> {
    let row = &p.row;
    let definition = &p.pinned.definition;
    let facts = &p.facts;
    let to: Option<(&str, Value)> = if row.record_kind.as_deref() == Some("contact") {
        Some(("contactId", json!(row.record_id)))
    } else if let Some(conversation) = facts.get("conversationId").and_then(Value::as_str) {
        Some(("conversationId", json!(conversation)))
    } else if let Some(contact) = facts.get("contactId").and_then(Value::as_str) {
        Some(("contactId", json!(contact)))
    } else {
        record_contact(&p.ctx, row).await?.map(|c| ("contactId", json!(c)))
    };
    let Some(to) = to else { return Ok(skip("There is no Contact to send to.")) };
    let channel = s(step, "channel").unwrap_or("");
    let address = s(step, "address").map(|a| js_trim(&render(a, &*p.values, true)).to_owned());
    if address.as_deref() == Some("") {
        let what = if channel == "email" { "email address" } else { "address" };
        return Ok(Plan::Skip(format!("There is no {what} in {} to send to.", s(step, "address").unwrap_or("the field"))));
    }
    let senders = definition.get("settings").and_then(|s| s.get("senders")).cloned().unwrap_or(Value::Null);
    let channel_account_id = step.get("channelAccountId").filter(|v| !v.is_null()).cloned().or_else(|| senders.get("channelAccountIds").and_then(|ids| ids.get(channel)).cloned());
    let template_id = step.get("emailTemplateId");
    let pin = template_id.and_then(|id| p.pinned.pins.as_array().and_then(|pins| pins.iter().find(|one| s(one, "kind") == Some(EMAIL_TEMPLATE_PIN) && one.get("id") == Some(id)).cloned()));
    let email = channel == "email";
    let cc = if email { copies_of(step.get("cc"), p) } else { Vec::new() };
    let bcc: Vec<String> = if email { copies_of(step.get("bcc"), p).into_iter().filter(|a| !cc.iter().any(|c| c.to_lowercase() == a.to_lowercase())).collect() } else { Vec::new() };
    let mut input = Map::new();
    input.insert(to.0.to_owned(), to.1);
    if let Some(address) = &address {
        input.insert("to".into(), json!(address));
    }
    input.insert("channel".into(), step.get("channel").cloned().unwrap_or(Value::Null));
    if let Some(body) = s(step, "body") {
        input.insert("body".into(), json!(render_text(p, body)));
    }
    if let Some(subject) = s(step, "subject") {
        input.insert("subject".into(), json!(one_line(&render_text(p, subject))));
    }
    if let Some(id) = channel_account_id.filter(|v| truthy(Some(v))) {
        input.insert("channelAccountId".into(), id);
    }
    if let Some(from) = s(step, "from").filter(|f| !f.is_empty()) {
        input.insert("from".into(), json!(render_text(p, from)));
    } else if email && let Some(from) = senders.get("email").and_then(Value::as_str).filter(|f| !f.is_empty()) {
        input.insert("from".into(), json!(render_text(p, from)));
    }
    if let Some(name) = from_name_of(step, &senders, p) {
        input.insert("fromName".into(), json!(name));
    }
    if let Some(id) = step.get("templateId").filter(|v| truthy(Some(v))) {
        input.insert("templateId".into(), id.clone());
    }
    if let Some(variables) = step.get("variables").filter(|v| truthy(Some(v))) {
        let rendered: Map<String, Value> = variables.as_object().map(|vars| vars.iter().map(|(name, value)| (name.clone(), json!(render_text(p, value.as_str().unwrap_or(""))))).collect()).unwrap_or_default();
        input.insert("variables".into(), Value::Object(rendered));
    }
    if let Some(id) = template_id.filter(|v| truthy(Some(v))) {
        input.insert("emailTemplateId".into(), id.clone());
    }
    if let Some(pin) = &pin {
        input.insert("emailTemplateVersion".into(), pin.get("version").cloned().unwrap_or(Value::Null));
    }
    if let Some(files) = step.get("mediaFileIds").filter(|f| f.as_array().is_some_and(|l| !l.is_empty())) {
        input.insert("mediaFileIds".into(), files.clone());
    }
    if email && !cc.is_empty() {
        input.insert("cc".into(), json!(cc));
    }
    if email && !bcc.is_empty() {
        input.insert("bcc".into(), json!(bcc));
    }
    if email
        && truthy(template_id)
        && let Some(preview) = s(step, "previewText").filter(|t| !js_trim(t).is_empty())
    {
        input.insert("previewText".into(), json!(render_text(p, preview)));
    }
    if !p.pinned.type_.is_empty() {
        input.insert("purpose".into(), json!(p.pinned.type_));
    }
    let input = Value::Object(input);
    let ctx = p.ctx.clone();
    let mark_as_read = truthy(definition.get("settings").and_then(|s| s.get("markAsRead")));
    let next = next_of(step);
    let key = id_of(step);
    let step = step.clone();
    let shown = input.clone();
    let done: PlanDone = Arc::new(move |answers| {
        let ctx = ctx.clone();
        let next = next.clone();
        let step = step.clone();
        let input = shown.clone();
        Box::pin(async move {
            let message = answers.into_iter().next().unwrap_or(Value::Null);
            let step_id = s(&step, "id").unwrap_or("");
            let message_id = s(&message, "id").map(str::to_owned);
            let status = s(&message, "status").filter(|st| !st.is_empty());
            let skipped = status.is_some_and(|st| MESSAGE_SKIPS.contains(&st));
            if mark_as_read
                && message_id.is_some()
                && let Some(conversation) = s(&message, "conversationId")
                && !skipped
                && let Err(error) = act(&ctx, "conversations.mark-read", json!({ "ids": [conversation] }), &format!("{step_id}.read"), None, None).await
                && Refused::of(&error).is_none()
            {
                return Err(error);
            }
            if skipped {
                let reason = match message.get("statusDetail") {
                    Some(Value::String(detail)) => detail.clone(),
                    Some(other) if !other.is_null() => js_string(Some(other)),
                    _ => format!("The message was {}.", status.unwrap_or("")),
                };
                return Ok(Done { input, output: message.clone(), message_id, ..plain(next.as_deref(), "skipped", Some(reason)) });
            }
            let not_sent = not_sent_of(&input, &message);
            if waits_for_send(&step) && message_id.is_some() && s(&message, "status") == Some("queued") {
                let words: Vec<&str> = ["Sending: waiting for the provider to take the message.", not_sent.as_deref().unwrap_or("")].into_iter().filter(|w| !w.is_empty()).collect();
                return Ok(Done {
                    input,
                    output: message.clone(),
                    message_id,
                    next: Some(step_id.to_owned()),
                    engine_branch: Some(SEND_BRANCH.sending.to_owned()),
                    ..plain(next.as_deref(), "waiting", Some(words.join(" ")))
                });
            }
            Ok(Done { input, output: message.clone(), message_id, ..plain(next.as_deref(), "done", not_sent) })
        })
    });
    Ok(Plan::Calls { calls: vec![call("conversations.send", input, key)], removes: None, done: Some(done) })
}

pub fn not_sent_of(input: &Value, message: &Value) -> Option<String> {
    if s(input, "channel") != Some("email") || (input.get("cc").is_none() && input.get("bcc").is_none()) {
        return None;
    }
    let status = js_string(message.get("status"));
    if MESSAGE_SKIPS.contains(&status.as_str()) {
        return None;
    }
    let list = message.get("notSentTo").and_then(Value::as_array)?;
    let words: Vec<String> = list
        .iter()
        .filter_map(|copy| match (s(copy, "address"), s(copy, "why")) {
            (Some(address), Some(why)) => Some(format!("Not sent to {address} ({why}).")),
            _ => None,
        })
        .collect();
    if words.is_empty() { None } else { Some(words.join(" ")) }
}

fn copies_of(entries: Option<&Value>, p: &Planning) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for entry in crate::js::strings(entries) {
        for part in render_text(p, &entry).split(',') {
            let address = js_trim(part).to_owned();
            if is_email(&address) && !out.iter().any(|kept| kept.to_lowercase() == address.to_lowercase()) {
                out.push(address);
            }
        }
    }
    out
}

fn from_name_of(step: &Value, senders: &Value, p: &Planning) -> Option<String> {
    let named = match step.get("fromName").filter(|v| !v.is_null()) {
        Some(name) => Some(name.clone()),
        None if s(step, "channel") == Some("email") => senders.get("fromName").filter(|v| !v.is_null()).cloned(),
        None => None,
    };
    let name = match named {
        None => String::new(),
        Some(named) => js_trim(&one_line(&render_text(p, named.as_str().unwrap_or("")))).to_owned(),
    };
    if name.is_empty() { None } else { Some(name) }
}

struct ActionCalls {
    calls: Vec<StepCall>,
    note: Option<String>,
}

enum Action {
    Skip(String),
    Calls(ActionCalls),
}

async fn action_plan(p: &Planning, step: &Value) -> Result<Plan, Error> {
    let action = match action_calls(p, step).await? {
        Action::Skip(reason) => return Ok(Plan::Skip(reason)),
        Action::Calls(action) => action,
    };
    let step_id = id_of(step);
    let list: Vec<StepCall> = action.calls.into_iter().enumerate().map(|(n, c)| StepCall { key: nth(&step_id, n), ..c }).collect();
    let shown = match list.first() {
        Some(first) if list.len() == 1 && first.after.is_none() => first.input.clone(),
        _ => Value::Array(list.iter().map(|c| json!(c.tool)).collect()),
    };
    let next = next_of(step);
    let note = action.note;
    let done = done_now(move |answers| Done { input: shown.clone(), output: answers.into_iter().next().unwrap_or(Value::Null), ..plain(next.as_deref(), "done", note.clone()) });
    Ok(Plan::Calls { calls: list, removes: None, done: Some(done) })
}

fn after(f: impl Fn(&[Value]) -> Value + Send + Sync + 'static) -> Option<Arc<dyn Fn(&[Value]) -> Value + Send + Sync>> {
    Some(Arc::new(f))
}

fn answer_id(out: Option<&Value>) -> String {
    out.and_then(|o| s(o, "id")).unwrap_or("").to_owned()
}

struct Chosen {
    user_id: Option<String>,
    note: Option<String>,
}

struct Members {
    kept: Vec<String>,
    note: Option<String>,
}

async fn members(p: &Planning, ids: &[String]) -> Result<Members, Error> {
    let db = db_of(&p.ctx)?;
    let place = p.row.place();
    let mut kept: Vec<String> = Vec::new();
    let mut left: Vec<String> = Vec::new();
    for id in ids {
        let user = user_in_sub_account(db, &place, id).await?;
        if user.ok {
            kept.push(id.clone());
        } else {
            let name = if user.name.is_empty() { id.clone() } else { user.name };
            left.push(format!("{name} is no longer a User of this Sub-account, so was skipped"));
        }
    }
    Ok(Members { kept, note: if left.is_empty() { None } else { Some(format!("{}.", left.join("; "))) } })
}

async fn in_turn(p: &Planning, step_id: &str, ids: &[String]) -> Result<Chosen, Error> {
    let Members { kept, note } = members(p, ids).await?;
    if kept.is_empty() {
        return Ok(Chosen { user_id: None, note });
    }
    let row = &p.row;
    let rows = db_of(&p.ctx)?
        .query(
            "SELECT count(*)::text AS n FROM workflow_enrollments WHERE account_id = $1 AND workflow_id = $2 AND id <> $3 AND log @> jsonb_build_array(jsonb_build_object('stepId', $4::text))",
            &[Param::from(&row.account_id), Param::from(&row.workflow_id), Param::from(&row.id), Param::from(step_id)],
        )
        .await?;
    let turn = rows.first().map_or(0.0, |r| madops_base::z::string_to_number(&r.string("n")));
    let turn = if turn.is_finite() { turn as usize } else { 0 };
    let user_id = ids.get(turn % ids.len()).cloned();
    if user_id.as_ref().is_some_and(|u| kept.contains(u)) {
        return Ok(Chosen { user_id, note });
    }
    Ok(Chosen { user_id: kept.get(turn % kept.len()).cloned(), note })
}

async fn chosen_of(p: &Planning, step_id: &str, assignee: &Value, owner: Option<String>) -> Result<Chosen, Error> {
    if assignee.as_str() == Some("owner") {
        return Ok(Chosen { user_id: owner, note: None });
    }
    if let Some(user_id) = assignee.as_object().filter(|a| a.contains_key("userId")).map(|a| a.get("userId").and_then(Value::as_str).map(str::to_owned)) {
        return Ok(Chosen { user_id, note: None });
    }
    in_turn(p, step_id, &crate::js::strings(assignee.get("turns"))).await
}

fn with_note(list: Vec<StepCall>, note: Option<String>) -> Action {
    Action::Calls(ActionCalls { calls: list, note })
}

fn bare(tool: &str, input: Value) -> StepCall {
    call(tool, input, String::new())
}

const DAY_MS: i64 = 86_400_000;

fn unit_ms(unit: &str) -> f64 {
    match unit {
        "minutes" => 60_000.0,
        "hours" => 3_600_000.0,
        "days" => 86_400_000.0,
        _ => f64::NAN,
    }
}

async fn action_calls(p: &Planning, step: &Value) -> Result<Action, Error> {
    let row = &p.row;
    let ctx = &p.ctx;
    let step_id = id_of(step);
    let owner = p.record.get("ownerId").and_then(Value::as_str).map(str::to_owned);
    let record_id = json!(row.record_id);
    match s(step, "kind").unwrap_or("") {
        "task" => {
            let assignee = step.get("assignee").unwrap_or(&Value::Null);
            let otherwise = s(step, "otherwise").filter(|id| assignee.as_str() == Some("owner") && !id.is_empty()).map(str::to_owned);
            let mut chosen = chosen_of(p, &step_id, assignee, owner).await?;
            if chosen.user_id.is_none() && chosen.note.is_none() && otherwise.is_some() {
                chosen = Chosen { user_id: otherwise, note: Some("The Record has no owner, so the Task went to the User chosen for that.".to_owned()) };
            }
            let Some(user_id) = chosen.user_id else {
                return Ok(Action::Skip(chosen.note.unwrap_or_else(|| NO_OWNER.to_owned())));
            };
            let Members { kept, note } = members(p, &[user_id]).await?;
            if kept.is_empty() {
                return Ok(Action::Skip(note.unwrap_or_else(|| "The Task has no one to go to.".to_owned())));
            }
            let due = step.get("dueIn").map(|due| {
                let amount = due.get("amount").and_then(Value::as_f64).unwrap_or(f64::NAN);
                json!(iso_ms(ctx.now() + (amount * unit_ms(s(due, "unit").unwrap_or(""))) as i64))
            });
            let input = obj(vec![
                ("title", Some(json!(render_text(p, s(step, "title").unwrap_or(""))))),
                ("description", s(step, "description").map(|d| json!(render_text(p, d)))),
                ("recordIds", Some(json!([record_id]))),
                ("assigneeIds", Some(json!(kept))),
                ("dueAt", due),
            ]);
            Ok(with_note(vec![bare("tasks.create", input)], chosen.note))
        }
        "manual-action" => {
            let assignee = step.get("assignee").filter(|a| !a.is_null()).cloned().unwrap_or_else(|| json!("owner"));
            let chosen = chosen_of(p, &step_id, &assignee, owner).await?;
            let kept = match &chosen.user_id {
                None => Vec::new(),
                Some(user_id) => members(p, std::slice::from_ref(user_id)).await?.kept,
            };
            let action = s(step, "action");
            let message = if action == Some("sms") { s(step, "message").map(|m| json!(render_text(p, m))) } else { None };
            let input = obj(vec![
                ("contactId", Some(record_id)),
                ("kind", step.get("action").cloned()),
                ("message", message),
                ("assigneeId", kept.first().map(|k| json!(k))),
                ("workflowId", Some(json!(row.workflow_id))),
                ("enrollmentId", Some(json!(row.id))),
            ]);
            Ok(with_note(vec![bare("conversations.manual-actions.create", input)], chosen.note))
        }
        "assign" => {
            let action = s(step, "action").unwrap_or("");
            if action == "clear-owner" {
                return Ok(with_note(vec![bare("records.owner.set", json!({ "recordId": record_id, "ownerId": null }))], None));
            }
            let user_ids = crate::js::strings(step.get("userIds"));
            if action == "add-followers" || action == "remove-followers" {
                let Members { kept, note } = members(p, &user_ids).await?;
                if kept.is_empty() {
                    return Ok(Action::Skip(note.unwrap_or_else(|| "The step names no one.".to_owned())));
                }
                let tool = if action == "add-followers" { "records.followers.add" } else { "records.followers.remove" };
                return Ok(with_note(vec![bare(tool, json!({ "recordId": record_id, "userIds": kept }))], note));
            }
            if truthy(step.get("keepExisting")) && owner.is_some() {
                return Ok(Action::Skip("The Record already has an owner, and the step keeps it.".to_owned()));
            }
            let chosen = if truthy(step.get("turns")) {
                in_turn(p, &step_id, &user_ids).await?
            } else {
                let first: Vec<String> = user_ids.into_iter().take(1).collect();
                let m = members(p, &first).await?;
                Chosen { user_id: m.kept.first().cloned(), note: m.note }
            };
            let Some(user_id) = chosen.user_id else {
                return Ok(Action::Skip(chosen.note.unwrap_or_else(|| "The step names no one to own the Record.".to_owned())));
            };
            Ok(with_note(vec![bare("records.owner.set", json!({ "recordId": record_id, "ownerId": user_id }))], chosen.note))
        }
        "opportunity" => {
            let several = truthy(step.get("allowSeveral")) || truthy(p.pinned.definition.get("settings").and_then(|s| s.get("allowMultipleOpportunities")));
            let staged = first_stage_of(ctx, step, several).await?;
            let (tool, input) = opportunity_call(&staged, row.record_id.as_deref(), &p.record, &*p.values, several);
            let made = bare(&tool, input);
            let status = step.get("status").cloned();
            match status {
                None => Ok(with_note(vec![made], None)),
                Some(status) if status.as_str() == Some("open") => Ok(with_note(vec![made], None)),
                Some(status) => {
                    let then = status.clone();
                    let set = StepCall { after: after(move |answers| json!({ "id": opportunity_id_of(answers.first().unwrap_or(&Value::Null)), "status": then })), ..bare("opportunities.status.set", json!({ "status": status })) };
                    Ok(with_note(vec![made, set], None))
                }
            }
        }
        "book-appointment" => {
            let (Some("contact"), Some(contact_id)) = (row.record_kind.as_deref(), row.record_id.as_deref()) else {
                return Ok(Action::Skip("An appointment is booked for a Contact, and this run has none.".to_owned()));
            };
            let mut book = Map::new();
            if let Some(calendar) = step.get("calendarId") {
                book.insert("calendarId".into(), calendar.clone());
            }
            book.insert("contactId".into(), json!(contact_id));
            if s(step, "when") == Some("given") {
                let said = s(step, "start").map(|start| js_trim(&render_text(p, start)).to_owned()).unwrap_or_default();
                match booking_start(&said) {
                    BookingStart::Problem(problem) => return Ok(Action::Skip(format!("The time to book {problem}, so no appointment was booked."))),
                    BookingStart::Start(start) => {
                        book.insert("start".into(), json!(start));
                    }
                    BookingStart::Local { date, time } => {
                        book.insert("local".into(), json!({ "date": date, "time": time }));
                    }
                }
            } else {
                let from = date_of(ctx.now() - DAY_MS, "UTC").into_string();
                let to = add_days(&from, 61).into_string();
                let offered = data_of(ctx.tools().call("calendars.slots.list", json!({ "calendarId": step.get("calendarId").cloned().unwrap_or(Value::Null), "from": from, "to": to })).await?)?;
                let now = ctx.now();
                let next = offered.get("slots").and_then(Value::as_array).and_then(|slots| slots.iter().find(|slot| s(slot, "start").and_then(madops_base::js::date_parse).is_some_and(|at| at > now)).cloned());
                let Some(next) = next else {
                    return Ok(Action::Skip("The Calendar has no open time in the next 60 days, so no appointment was booked.".to_owned()));
                };
                book.insert("start".into(), next.get("start").cloned().unwrap_or(Value::Null));
            }
            let book = bare("calendars.bookings.create", Value::Object(book));
            let Some(status) = s(step, "status").map(str::to_owned) else { return Ok(with_note(vec![book], None)) };
            if status.to_lowercase() == "booked" {
                return Ok(with_note(vec![book], None));
            }
            if !status_here(ctx, &status).await? {
                return Ok(Action::Skip(format!("\"{status}\" is no appointment status here any more, so no appointment was booked. Choose another in the step.")));
            }
            let then = status.clone();
            let update = StepCall { after: after(move |answers| json!({ "id": answer_id(answers.first()), "status": then })), ..bare("calendars.bookings.update", json!({ "status": status })) };
            Ok(with_note(vec![book, update], None))
        }
        "appointment-status" => {
            let mut target = Map::new();
            if s(step, "appointment") == Some("trigger") {
                let named = trigger_booking(ctx, row.record_kind.as_deref(), row.record_id.as_deref(), (p.values)(TRIGGER_BOOKING, None).as_ref(), TRIGGER_BOOKING_NONE, TRIGGER_BOOKING_NO_CONTACT).await?;
                let id = match named {
                    Booking::Skip(reason) => return Ok(Action::Skip(reason)),
                    Booking::Id(id) => id,
                };
                target.insert("id".into(), json!(id));
                if let Some(occurrence) = (p.values)("trigger.occurrenceDate", None).and_then(|o| o.as_str().map(str::to_owned)).filter(|o| OCCURRENCE_DATE.is_match(o)) {
                    target.insert("occurrenceDate".into(), json!(occurrence));
                }
            } else {
                let (Some("contact"), Some(contact_id)) = (row.record_kind.as_deref(), row.record_id.as_deref()) else {
                    return Ok(Action::Skip("An appointment's status is set for a Contact, and this run has none.".to_owned()));
                };
                let calendar = step.get("calendarId");
                let mut ask = Map::new();
                ask.insert("contactId".into(), json!(contact_id));
                ask.insert("filter".into(), json!("upcoming"));
                ask.insert("limit".into(), json!(50));
                if let Some(calendar) = calendar {
                    ask.insert("calendarIds".into(), json!([calendar]));
                }
                let listed = data_of(ctx.tools().call("calendars.bookings.list", Value::Object(ask)).await?)?;
                let now = ctx.now() as f64;
                let parsed = |v: Option<&Value>| v.and_then(Value::as_str).and_then(madops_base::js::date_parse).map_or(f64::NAN, |at| at as f64);
                let mut next: Option<(Value, f64, Option<Value>)> = None;
                for booking in listed.get("bookings").and_then(Value::as_array).cloned().unwrap_or_default() {
                    let id = booking.get("id").cloned().unwrap_or(Value::Null);
                    let mut found: Option<(Value, f64, Option<Value>)> = None;
                    if booking.get("series") == Some(&Value::Null) {
                        found = Some((id, parsed(booking.get("start")), None));
                    } else {
                        let read = data_of(ctx.tools().call("calendars.bookings.get", json!({ "id": id })).await?)?;
                        let mut live: Vec<(Option<Value>, f64)> = read
                            .get("occurrences")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default()
                            .iter()
                            .filter(|o| !(s(o, "state") == Some("cancelled") || o.get("start") == Some(&Value::Null) || o.get("end") == Some(&Value::Null) || parsed(o.get("end")) <= now))
                            .map(|o| (o.get("originalDate").cloned(), parsed(o.get("start"))))
                            .collect();
                        live.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                        if let Some((date, start)) = live.into_iter().next() {
                            found = Some((id, start, date));
                        }
                    }
                    if let Some(found) = found
                        && next.as_ref().is_none_or(|n| found.1 < n.1)
                    {
                        next = Some(found);
                    }
                }
                let Some((id, _, occurrence)) = next else {
                    let on = if calendar.is_none() { "" } else { " on that Calendar" };
                    return Ok(Action::Skip(format!("The Contact has no upcoming appointment{on}.")));
                };
                target.insert("id".into(), id);
                if let Some(occurrence) = occurrence {
                    target.insert("occurrenceDate".into(), occurrence);
                }
            }
            let status = s(step, "status").unwrap_or("");
            if status.to_lowercase() == "cancelled" {
                return Ok(with_note(vec![bare("calendars.bookings.cancel", Value::Object(target))], None));
            }
            target.insert("status".into(), json!(status));
            Ok(with_note(vec![bare("calendars.bookings.update", Value::Object(target))], None))
        }
        "invoice" => {
            let lines: Vec<Value> = step
                .get("items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|item| obj(vec![("description", Some(json!(render_text(p, s(item, "name").unwrap_or(""))))), ("quantity", item.get("quantity").cloned()), ("unitAmount", item.get("unitPrice").cloned())]))
                .collect();
            let now = ctx.now();
            let day = |days: f64| iso_ms(now + (days * DAY_MS as f64) as i64).chars().take(10).collect::<String>();
            let channels = step.get("channels").cloned();
            let due = step.get("dueInDays").and_then(Value::as_f64);
            let document = s(step, "document");
            if document == Some("estimate") {
                let then = channels.clone();
                let create = bare("payments.estimates.create", json!({ "contactIds": [record_id], "lines": lines, "expiresOn": day(due.unwrap_or(30.0)) }));
                let send = StepCall {
                    after: after(move |answers| obj(vec![("id", Some(json!(answer_id(answers.first())))), ("channels", then.clone())])),
                    ..bare("payments.estimates.send", obj(vec![("channels", channels)]))
                };
                return Ok(with_note(vec![create, send], None));
            }
            if document != Some("invoice") {
                return Ok(Action::Skip("A recurring invoice is not sent from a workflow yet.".to_owned()));
            }
            let then = channels.clone();
            let create = bare("payments.invoices.create", obj(vec![("contactId", Some(record_id)), ("lines", Some(json!(lines))), ("dueOn", due.map(|d| json!(day(d))))]));
            let send = StepCall {
                after: after(move |answers| obj(vec![("ids", Some(json!([answer_id(answers.first())]))), ("channels", then.clone())])),
                ..bare("payments.invoices.send", obj(vec![("channels", channels)]))
            };
            Ok(with_note(vec![create, send], None))
        }
        _ => Ok(Action::Calls(ActionCalls { calls: Vec::new(), note: None })),
    }
}

static OCCURRENCE_DATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}-\d{2}-\d{2}$").expect("occurrence date"));

async fn status_here(ctx: &Ctx, status: &str) -> Result<bool, Error> {
    let listed = data_of(ctx.tools().call("calendars.statuses.list", json!({})).await?)?;
    let wanted = status.to_lowercase();
    Ok(listed.get("statuses").and_then(Value::as_array).is_some_and(|list| {
        list.iter().any(|st| {
            let name = s(st, "name").unwrap_or("");
            name.to_lowercase() == wanted && name != "held" && name != "cancelled"
        })
    }))
}

async fn remove_opportunities(p: &Planning, step: &Value) -> Result<Plan, Error> {
    let next = next_of(step);
    let Some(contact_id) = step_contact(&p.ctx, &p.row).await? else {
        return Ok(skip("An Opportunity is removed for a Contact, and this run has none."));
    };
    let find = obj(vec![
        ("pipelineId", step.get("pipelineId").cloned()),
        ("filter", Some(opportunities_of(&contact_id, None))),
        ("limit", Some(json!(MOST_REMOVED))),
        ("count", Some(json!(false))),
    ]);
    let listed = data_of(p.ctx.tools().call("opportunities.list", find.clone()).await?)?;
    let found: Vec<Value> = listed.get("opportunities").and_then(Value::as_array).cloned().unwrap_or_default();
    if found.is_empty() {
        let done = done_now(move |_| Done { input: find.clone(), ..plain(next.as_deref(), "done", Some("The Contact has no Opportunity in this pipeline, so none was removed.".to_owned())) });
        return Ok(Plan::Calls { calls: Vec::new(), removes: None, done: Some(done) });
    }
    let step_id = id_of(step);
    let kept: Arc<dyn Fn(&Value) -> Value + Send + Sync> = Arc::new(kept_of);
    let list: Vec<StepCall> = found
        .iter()
        .enumerate()
        .map(|(n, o)| StepCall { kept: Some(kept.clone()), ..call("opportunities.delete", obj(vec![("id", o.get("id").cloned())]), nth(&step_id, n)) })
        .collect();
    let shown = Value::Array(list.iter().map(|c| c.input.clone()).collect());
    let removes = list.len() as i64;
    let done = done_now(move |answers| Done { input: shown.clone(), output: one_or_all(answers), ..plain(next.as_deref(), "done", None) });
    Ok(Plan::Calls { calls: list, removes: Some(removes), done: Some(done) })
}

pub fn kept_of(found: &Value) -> Value {
    let or_null = |key: &str| Some(found.get(key).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null));
    obj(vec![("id", found.get("id").cloned()), ("name", or_null("name")), ("pipelineId", or_null("pipelineId")), ("stageId", or_null("stageId")), ("status", or_null("status"))])
}

pub fn opportunities_of(contact_id: &str, status: Option<&str>) -> Value {
    let contact = json!({ "field": "contactId", "op": "is", "value": contact_id });
    match status {
        None => contact,
        Some(status) => json!({ "all": [contact, { "field": "status", "op": "is", "value": status }] }),
    }
}

async fn hidden_copy(ctx: &Ctx, row: &PlanRow, changes: &[Value]) -> Result<Option<(String, String)>, Error> {
    if ctx.visibility.hidden_fields.is_empty() {
        return Ok(None);
    }
    let copies: Vec<&Value> = changes.iter().filter(|c| s(c, "op") == Some("copy") && c.get("from").is_some_and(Value::is_string)).collect();
    if copies.is_empty() {
        return Ok(None);
    }
    let defs = load_fields(db_of(ctx)?, &row.place(), row.record_kind.as_deref(), LoadFields::default()).await?;
    let hidden = hidden_keys(&defs, &ctx.visibility);
    let found = copies.into_iter().find(|c| {
        let from = s(c, "from").unwrap_or("");
        hidden.contains(from.strip_prefix("fields.").unwrap_or(from))
    });
    Ok(found.map(|c| (js_string(c.get("field")), s(c, "from").unwrap_or("").to_owned())))
}

pub async fn targets_of(ctx: &Ctx, row: &PlanRow, target: Option<&Value>) -> Result<Vec<(String, String)>, Error> {
    let linked = target.and_then(Value::as_object).and_then(|t| t.get("linked")).cloned();
    let (Some(record_id), Some(record_kind)) = (&row.record_id, &row.record_kind) else { return Ok(Vec::new()) };
    let Some(linked) = linked.filter(|l| truthy(Some(l))) else { return Ok(vec![(record_id.clone(), record_kind.clone())]) };
    let read = ctx.tools().call("records.links.list", json!({ "recordId": record_id })).await?;
    let links = data_of(read)?;
    let list = links.get("links").and_then(Value::as_array).cloned().unwrap_or_default();
    Ok(list
        .iter()
        .filter(|l| {
            let label = linked.get("labelId").is_none_or(|want| l.get("labelId") == Some(want));
            let kind = linked.get("kind").is_none_or(|want| l.get("other").and_then(|o| o.get("kind")) == Some(want));
            label && kind
        })
        .map(|l| {
            let other = l.get("other").cloned().unwrap_or(Value::Null);
            (s(&other, "id").unwrap_or("").to_owned(), s(&other, "kind").unwrap_or("").to_owned())
        })
        .collect())
}

pub async fn step_contact(ctx: &Ctx, row: &PlanRow) -> Result<Option<String>, Error> {
    let Some(record_id) = &row.record_id else { return Ok(None) };
    if row.record_kind.as_deref() == Some("contact") {
        return Ok(Some(record_id.clone()));
    }
    record_contact(ctx, row).await
}
