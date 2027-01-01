// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::ids::is_uuid;
use madops_base::context::{CallResult, Ctx};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::kit::{reader_as, without_secrets_of};
use madops_base::record::Place;
use madops_base::record::country::place_today;
use madops_base::record::access::{owners_and_admins, user_in_sub_account};
use madops_base::record::fields::{LoadFields, hidden_keys, load_fields};
use madops_base::record::filter::{FilterEnvOptions, Reader, filter_env, record_values};
use madops_base::record::hooks::{hidden_kind_module, sees_record};
use madops_base::record::kinds::{kind_spec, standard_values};
use madops_base::record::merge::fill_blank;
use madops_base::record::merge_fields::{MergeNames, knows_merge_field, merge_key, merge_text};
use madops_base::record::ahead_of;
use madops_base::record::state::{find_records, lock_records};
use madops_base::shared::email::is_email;
use madops_base::shared::local_time::{add_days, date_of, instant_at, local_date};
use madops_base::shared::wallet_refusal::{is_wallet_refusal, is_wallet_stop};
use madops_base::tenant::{Principal, PrincipalKind};
use madops_base::tool::{BoxFuture, RoleAction, Tool};
use madops_base::z::{js_trim, number_string};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::catalogue::{CONTACT_FIELDS, SENDING_KINDS, step_tools};
use crate::definition::{TEMPLATE_FIELDS, merge_fields, render, render_deep, render_fields, render_html, render_input, steps_of, template_values};
use crate::enrollments::{EnrollmentRow, came_by_merge, end_enrollments, enrollments_here, merge_fields_hidden_from, owner_was_given};
use crate::js::{Obj, string as js_string};
use crate::program::{Pinned, SEND_BRANCH, pays_wallet, waits_for_send};
use crate::publishing::EMAIL_TEMPLATE_PIN;
use crate::store::db_of;
use crate::timed::timed_now;
use crate::tools::acting::{
    BookingStart, Done, GIVEN_TIME_FORMS, Refused, TRIGGER_BOOKING_NO_CONTACT, TRIGGER_BOOKING_NONE, act, booking_start, data_of, first_stage_of, joined, opportunity_call,
    opportunity_id_of, plain, refuse, tool_input_of, trigger_booking, visitor_keys_in_input, wallet_wait,
};
use crate::tools::common::{MODULE, catalogue};
use crate::tools::group_actions::GROUP_TOOL;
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
    pub test: bool,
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
            test: row.test,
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
    pub contact: Obj,
    pub contact_id: Option<String>,
    pub values: Values,
    pub untrusted: Untrusted,
    pub facts: Obj,
    pub row: PlanRow,
    pub run: EnrollmentRow,
    pub pinned: Arc<Pinned>,
}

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

fn contact_of(p: &Planning) -> &str {
    p.contact_id.as_deref().unwrap_or("")
}

const FOR_A_CONTACT: [&str; 12] = [
    "offer-access", "badge", "channel-access", "affiliate", "manual-action", "book-appointment", "invoice", "opportunity", "conversation", "log-call", "voicemail-drop", "review-request",
];
pub const NO_CONTACT: &str = "This step acts for a Contact, and this run has none.";

fn render_text(p: &Planning, text: &str) -> String {
    render(text, &*p.values, false)
}

const TRIGGER_BOOKING: &str = "trigger.bookingId";

const TEXT_FIELDS: [&str; 9] = ["firstName", "lastName", "email", "phone", "type", "city", "companyName", "timeZone", "source"];

const MOST_REMOVED: i64 = 100;
const MOST_CONVERSATIONS: i64 = 50;

pub const SENDING_TOOLS: [&str; 6] = ["conversations.send", "email.send", "calls.start", "voicemail-drops.send", "review-requests.send", "live-ai-agents.outbound.start"];

pub const MESSAGE_SKIPS: [&str; 3] = ["blocked", "failed", "cancelled"];

pub const NO_OWNER: &str = "The Record has no owner to give the Task to. Choose in the step who gets it then.";

pub async fn plan_of(p: &Planning, step: &Value) -> Result<Option<Plan>, Error> {
    let kind = s(step, "kind").unwrap_or("");
    if p.contact_id.is_none() && (FOR_A_CONTACT.contains(&kind) || (kind == "tool" && merge_fields(step).iter().any(|name| name == "contact.id"))) {
        return Err(refuse(contact_missing(p, NO_CONTACT).await?, false));
    }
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
    let targets = targets_of(&p.ctx, &p.row, p.contact_id.as_deref(), step.get("target")).await?;
    if targets.is_empty() {
        return Ok(skip(&none_linked(&p.ctx, &p.row.place(), step, "tag").await));
    }
    let tool = if s(step, "action") == Some("add") { "records.tags.add" } else { "records.tags.remove" };
    let tags: Vec<String> = crate::js::strings(step.get("tags")).iter().map(|t| render_text(p, t)).collect();
    let step_id = id_of(step);
    Ok(calls(targets.iter().enumerate().map(|(n, (id, _))| call(tool, json!({ "recordId": id, "tags": tags }), format!("{step_id}.{n}"))).collect()))
}

fn offer_access_plan(p: &Planning, step: &Value) -> Plan {
    let contact_id = contact_of(p);
    let tool = if s(step, "action") == Some("grant") { "memberships.entitlements.grant" } else { "memberships.entitlements.revoke" };
    let input = obj(vec![("offerId", step.get("offerId").cloned()), ("contactIds", Some(json!([contact_id])))]);
    calls(vec![call(tool, input, format!("{}.0", id_of(step)))])
}

fn badge_plan(p: &Planning, step: &Value) -> Plan {
    let contact_id = contact_of(p);
    let badge = step.get("badgeId").cloned();
    let (tool, input) = if s(step, "action") == Some("award") {
        ("memberships.badges.award", obj(vec![("badgeId", badge), ("contactIds", Some(json!([contact_id])))]))
    } else {
        ("memberships.badges.revoke", obj(vec![("badgeId", badge), ("contactId", Some(json!(contact_id)))]))
    };
    calls(vec![call(tool, input, format!("{}.0", id_of(step)))])
}

fn channel_access_plan(p: &Planning, step: &Value) -> Plan {
    let contact_id = contact_of(p);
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
    let contact_id = contact_of(p);
    let step_id = id_of(step);
    let one = |tool: &str, input: Value| calls(vec![call(tool, input, format!("{step_id}.0"))]);
    let action = s(step, "action").unwrap_or("");
    let filled = |key: &str| match s(step, key) {
        None => String::new(),
        Some(text) => js_trim(&render_text(p, text)).to_owned(),
    };
    if action == "add" {
        let given = |key: &str| Some(filled(key)).filter(|text| !text.is_empty()).map(|text| json!(text));
        return Ok(one("affiliates.create", obj(vec![("programId", step.get("campaignId").cloned()), ("contactId", Some(json!(contact_id))), ("coupon", given("coupon")), ("payoutEmail", given("payoutEmail"))])));
    }
    if action == "record-sale" {
        let Some(amount) = step.get("amount") else { return Err(refuse("The step names no sale amount to record.", true)) };
        return Ok(one("affiliates.sales.add", json!({ "contactId": contact_id, "amount": amount, "programId": step["campaignId"] })));
    }
    if action == "refer" {
        let affiliate_id = filled("affiliateId");
        if affiliate_id.is_empty() {
            return Err(refuse("The step names no affiliate to refer the Contact to.", false));
        }
        return Ok(one("affiliates.referrals.record", json!({ "affiliateId": affiliate_id, "contactId": contact_id, "programId": step["campaignId"] })));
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
            return Err(refuse("An update step names nothing to change, so the affiliate was left as they are.", false));
        }
        return Ok(one("affiliates.update", Value::Object(input)));
    }
    Ok(one("affiliates.remove", obj(vec![("id", affiliate_id)])))
}

async fn note_plan(p: &Planning, step: &Value) -> Result<Plan, Error> {
    let targets = targets_of(&p.ctx, &p.row, p.contact_id.as_deref(), step.get("target")).await?;
    if targets.is_empty() {
        return Ok(skip(&none_linked(&p.ctx, &p.row.place(), step, "add the note to").await));
    }
    let ids: Vec<&String> = targets.iter().map(|(id, _)| id).collect();
    let body = render_text(p, s(step, "body").unwrap_or(""));
    Ok(calls(vec![call("records.notes.create", json!({ "recordIds": ids, "body": body }), format!("{}.0", id_of(step)))]))
}

pub fn find_tool(name: &str) -> Option<Arc<Tool>> {
    catalogue().into_iter().find(|t| t.name == name)
}

async fn tool_plan(p: &Planning, step: &Value) -> Result<Plan, Error> {
    let raw = step.get("input").cloned().unwrap_or(Value::Null);
    if merge_fields(&raw).iter().any(|name| js_trim(name.split('|').next().unwrap_or("")) == TRIGGER_BOOKING) {
        trigger_booking(
            &p.ctx,
            p.row.record_kind.as_deref(),
            p.row.record_id.as_deref(),
            (p.values)(TRIGGER_BOOKING, None).as_ref(),
            "This Enrollment did not start from an appointment, so the step had no appointment to act on.",
            "A step on the run's appointment acts for a Contact, and this run has none.",
        )
        .await?;
    }
    let tool_name = s(step, "tool").unwrap_or("").to_owned();
    let called = find_tool(&tool_name);
    let empty = Obj::new();
    let raw_obj = raw.as_object().unwrap_or(&empty);
    let rendered = tool_input_of(called.as_deref(), raw_obj, render_input(&tool_name, &raw, &*p.values), &*p.values)?;
    let mut input = match rendered {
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
    let next = next_of(step);
    let shown = input.clone();
    if tool_name == GROUP_TOOL && input.get("source").is_none() && input.is_object() {
        input["source"] = json!({ "module": MODULE, "id": p.row.id });
    }
    let done = done_now(move |answers| Done { input: shown.clone(), output: answers.into_iter().next().unwrap_or(Value::Null), ..plain(next.as_deref(), "done", None) });
    let step_call = StepCall { visitor_keys: Some(visitor_keys), kept: Some(kept), ..call(s(step, "tool").unwrap_or(""), input, format!("{}.0", id_of(step))) };
    Ok(Plan::Calls { calls: vec![step_call], removes: Some(removes), done: Some(done) })
}

#[derive(Clone)]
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

async fn added(p: &Planning, (id, kind): &(String, String), field: &str, pending: Option<&Value>, by: &Value) -> Result<Value, Error> {
    let refuse = |message: String| Refused { message, setup: true, code: String::new() }.into_error();
    let db = db_of(&p.ctx)?;
    let place = p.row.place();
    let env = filter_env(db, &place, kind, Reader::Context(&p.ctx), FilterEnvOptions { linked: Some(false), ..FilterEnvOptions::default() }).await?;
    let key = field.strip_prefix("fields.").unwrap_or(field);
    if env.hidden.contains(key) {
        return Err(refuse(format!("The publisher's Role hides the field \"{key}\", so this step cannot add to it. Someone whose Role sees it must publish the workflow again.")));
    }
    let def = env.defs.iter().find(|d| d.key == key && d.deleted_at.is_none());
    let value_of_opportunity = def.is_none() && env.spec.money_columns.iter().any(|c| c == key);
    if !value_of_opportunity && !def.is_some_and(|d| ["number", "money"].contains(&d.type_.as_str())) {
        return Err(refuse(format!("{key} is not a number or money field, so nothing can be added to it.")));
    }
    let amount = |v: &Value| match (v, def) {
        (Value::Null, _) => Some(0.0),
        (Value::String(text), Some(def)) => def.number_in(text).ok(),
        (Value::Object(money), _) => money.get("amountMicros").and_then(Value::as_f64).map(|n| n / 1e6).filter(|_| s(v, "currency").is_none_or(|given| def.is_none_or(|def| def.takes_currency(given)))),
        _ => Some(crate::js::number(Some(v))).filter(|n| n.is_finite()),
    };
    let not_a_number = |v: &Value| Refused { message: format!("\"{}\" is not a number, so nothing was added to {key}.", merge_text(v, None).unwrap_or_else(|| crate::js::text(Some(v)))), setup: false, code: String::new() }.into_error();
    let currency = s(by, "currency").filter(|c| !c.is_empty()).map(str::to_owned);
    let by = amount(by).filter(|_| !by.is_null()).ok_or_else(|| not_a_number(by))?;
    let now = match pending {
        Some(value) => amount(value).ok_or_else(|| not_a_number(value))?,
        None => {
            lock_records(db, &place, std::slice::from_ref(id)).await?;
            let held = record_values(db, &env, std::slice::from_ref(id), key, "field").await?.shift_remove(id).unwrap_or(Value::Null);
            amount(&held).ok_or_else(|| not_a_number(&held))? / if value_of_opportunity { 1e6 } else { 1.0 }
        }
    };
    let sum = ((now + by) * 1e6).round();
    if !value_of_opportunity {
        return Ok(crate::js::num_value(sum / 1e6));
    }
    let mut value = json!({ "amountMicros": crate::js::num_value(sum) });
    if let Some(currency) = currency {
        value["currency"] = json!(currency);
    }
    Ok(value)
}

async fn update_plan(p: &Planning, step: &Value) -> Result<Plan, Error> {
    let changes: Vec<Value> = step.get("changes").and_then(Value::as_array).cloned().unwrap_or_default();
    if let Some((field, from)) = hidden_copy(&p.ctx, &p.row, &changes).await? {
        return Err(refuse(
            format!("The publisher's Role does not allow seeing the hidden field \"{from}\", so this step cannot copy it into \"{field}\". Someone whose Role sees it must publish the workflow again."),
            true,
        ));
    }
    let mut set = Fields(Vec::new());
    let mut adds: Vec<(String, Value)> = Vec::new();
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
            change.get("value").map(|v| render_fields(v, &*p.values))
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
            Some(v @ Value::Object(_)) if TEXT_FIELDS.contains(&field.as_str()) => Some(merge_text(&v, None).map_or(v, Value::String)),
            other => other,
        };
        if op == "add" {
            adds.push((field, value.unwrap_or(Value::Null)));
        } else {
            adds.retain(|(added, _)| *added != field);
            set.set(&field, value);
        }
    }
    let targets = targets_of(&p.ctx, &p.row, p.contact_id.as_deref(), step.get("target")).await?;
    if targets.is_empty() {
        return Ok(skip(&none_linked(&p.ctx, &p.row.place(), step, "update").await));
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
    let mut unsaved: Vec<Refused> = Vec::new();
    let mut nothing_to_add = 0;
    for target in &targets {
        let (id, kind) = target;
        let mut set = set.clone();
        for (field, by) in &adds {
            let pending = set.0.iter().find(|(key, _)| key == field).and_then(|(_, value)| value.clone());
            match added(p, target, field, pending.as_ref(), by).await {
                Ok(sum) => set.set(field, Some(sum)),
                Err(error) => {
                    unsaved.push(Refused::of(&error).ok_or(error)?);
                    let amount = by.get("amountMicros").unwrap_or(by);
                    nothing_to_add += usize::from(amount.is_null() || amount.as_str().is_some_and(|text| js_trim(text).is_empty()));
                }
            }
        }
        if kind != "contact" {
            if !set.0.is_empty() {
                add("records.update", json!({ "kind": kind, "id": id, "fields": set.value() }));
            }
            continue;
        }
        let mut input = Fields(vec![("id".to_owned(), Some(json!(id)))]);
        let mut fields = Fields(Vec::new());
        let mut dnd: Vec<Value> = Vec::new();
        for (field, value) in &set.0 {
            let said = js_string(value.as_ref());
            if (field == "dnd" || field.starts_with("dnd.")) && value.as_ref().is_some_and(|v| !v.is_null()) && !["true", "false"].contains(&said.as_str()) {
                unsaved.push(Refused { message: format!("Do Not Disturb is turned on with true and off with false; \"{said}\" is neither, so it was left as it is."), setup: true, code: String::new() });
                continue;
            }
            let on = said == "true";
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
    if list.is_empty() && !unsaved.is_empty() {
        return Err(unsaved.swap_remove(0).into_error());
    }
    let next = next_of(step);
    let shown = if list.len() == 1 { list[0].input.clone() } else { Value::Array(list.iter().map(|c| json!({ "tool": c.tool, "input": c.input })).collect()) };
    let partly = unsaved.len() > nothing_to_add;
    let reason = joined(&unsaved.into_iter().map(|refused| refused.message).collect::<Vec<_>>());
    let done = done_now(move |answers| Done { input: shown.clone(), output: one_or_all(answers), partly, ..plain(next.as_deref(), "done", reason.clone()) });
    Ok(Plan::Calls { calls: list, removes: None, done: Some(done) })
}

async fn delete_plan(p: &Planning, step: &Value) -> Result<Plan, Error> {
    let targets = targets_of(&p.ctx, &p.row, p.contact_id.as_deref(), step.get("target")).await?;
    if targets.is_empty() {
        return Ok(skip(&none_linked(&p.ctx, &p.row.place(), step, "delete").await));
    }
    let db = db_of(&p.ctx)?;
    let ids: Vec<String> = targets.iter().map(|(id, _)| id.clone()).collect();
    let found = find_records(db, &p.row.place(), &ids, false).await?;
    let live: Vec<(String, String)> = targets.into_iter().filter(|(id, _)| found.get(id).is_some_and(|r| r.deleted_at.is_none())).collect();
    if live.is_empty() {
        return Ok(skip("The Record is already in the trash."));
    }
    if live.iter().any(|(_, kind)| kind == "contact") && !ahead_of(db, &p.row.place(), &live.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>(), p.ctx.now()).await?.is_empty() {
        return Err(refuse("The Contact was not deleted, because they have an appointment that is still to come. Cancel it first, or delete the Contact by hand and choose there what happens to the appointment.", false));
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
    let contact_id = contact_of(p);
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
    let contact_id = contact_of(p);
    let filled = |key: &str| match s(step, key) {
        None => String::new(),
        Some(text) => js_trim(&render_text(p, text)).to_owned(),
    };
    let said = s(step, "at").map(|at| js_trim(&render(at, &*p.values, true)).to_owned()).unwrap_or_default();
    let mut at = p.ctx.now();
    if !said.is_empty() {
        match booking_start(&said) {
            BookingStart::Problem(problem) => {
                let problem = if problem.ends_with(GIVEN_TIME_FORMS) {
                    format!("(\"{said}\") is not a date and time in the workflow's zone (2026-12-01 14:00, or 12/01/2026 2:00 PM) or an instant with its zone (2026-12-01T14:00:00Z)")
                } else {
                    problem
                };
                return Err(refuse(format!("The call's time {problem}, so the call was not logged."), false));
            }
            BookingStart::Start(start) => at = madops_base::js::date_parse(&start).unwrap_or(at),
            BookingStart::Local { date, time } => {
                let date = local_date(&date).map_err(|e| Error::other(e.to_string()))?;
                at = instant_at(&date, &time, &window_zone(&p.ctx, &p.contact, &p.pinned).await?);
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
        return Err(refuse("The call's length is not a number of seconds, so the call was not logged.", false));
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
    if let Some(contact_id) = &p.contact_id {
        offered.insert("contactId".into(), json!(contact_id));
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
            if unsent.wallet.is_some() && pays_wallet(&step) {
                return wallet_wait(step_id, unsent.wallet.as_deref(), &unsent.reason, timed_now());
            }
            return Done { refused: s(&output, "status") == Some("failed"), input: shown.clone(), stops: if has_branches { Some(true) } else { None }, output, ..plain(next.as_deref(), "skipped", Some(unsent.reason)) };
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
    pub setup: bool,
    pub wallet: Option<String>,
}

pub fn wallet_block(code: Option<&str>) -> Option<String> {
    code.filter(|c| is_wallet_stop(Some(c)) || is_wallet_refusal(Some(c))).map(str::to_owned)
}

pub fn not_acted(output: &Value) -> Option<NotActed> {
    let o = output.as_object()?;
    let status = o.get("status").and_then(Value::as_str);
    let status = status.filter(|s| matches!(*s, "blocked" | "failed" | "skipped"))?;
    let reason = match o.get("statusDetail").and_then(Value::as_str).filter(|d| !d.is_empty()) {
        Some(detail) => detail.to_owned(),
        None => format!("It was {status}."),
    };
    let wallet = wallet_block(o.get("blockedReason").and_then(Value::as_str).filter(|_| status == "blocked"));
    let setup = status == "failed" && o.get("channelAccountId").is_none_or(Value::is_null);
    Some(NotActed { reason, setup, wallet })
}

async fn linked_contacts(ctx: &Ctx, kind: &str, id: &str) -> Result<Vec<String>, Error> {
    if !kind.starts_with("custom:") {
        return Ok(Vec::new());
    }
    let CallResult::Ok { data: links, .. } = ctx.tools().call("records.links.list", json!({ "recordId": id })).await? else { return Ok(Vec::new()) };
    let others = links.get("links").and_then(Value::as_array).into_iter().flatten().filter_map(|link| link.get("other"));
    let mut out: Vec<String> = others.filter(|other| s(other, "kind") == Some("contact")).filter_map(|other| s(other, "id")).map(str::to_owned).collect();
    out.sort_unstable();
    out.dedup();
    Ok(out)
}

async fn contact_missing(p: &Planning, plain: &str) -> Result<String, Error> {
    let (Some(kind), Some(id)) = (&p.row.record_kind, &p.row.record_id) else { return Ok(plain.to_owned()) };
    let several = linked_contacts(&p.ctx, kind, id).await?.len() > 1;
    Ok(if several { "Several Contacts are linked to this Record, so none was chosen.".to_owned() } else { plain.to_owned() })
}

async fn record_contact(ctx: &Ctx, row: &PlanRow) -> Result<Option<String>, Error> {
    let (Some(kind), Some(id)) = (&row.record_kind, &row.record_id) else { return Ok(None) };
    contact_on(ctx, &row.place(), kind, id).await
}

pub async fn contact_on(ctx: &Ctx, place: &Place, kind: &str, id: &str) -> Result<Option<String>, Error> {
    if kind_spec(kind).contact_column().is_none() {
        return Ok(<[String; 1]>::try_from(linked_contacts(ctx, kind, id).await?).ok().map(|[one]| one));
    }
    let found = standard_values(db_of(ctx)?, place, kind, &[id.to_owned()], &["contactId".to_owned()], false).await?;
    let contact = found.get(id).and_then(|values| values.get("contactId")).and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_owned);
    Ok(contact)
}

static CONTROLS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{Cc}+").expect("control characters"));

fn one_line(value: &str) -> String {
    CONTROLS.replace_all(value, " ").into_owned()
}

pub fn answering(mut ask: Value, facts: &Obj) -> Value {
    if let Some(message) = started_by(facts) {
        ask["answers"] = json!(message);
    }
    ask
}

pub fn started_by(facts: &Obj) -> Option<&str> {
    facts.get("messageId").and_then(Value::as_str)
}

pub fn started_by_chat(facts: &Obj) -> Option<&str> {
    started_by(facts).filter(|id| facts.get("channel").and_then(Value::as_str) == Some("live-chat") && is_uuid(id))
}

pub const CHAT_MESSAGE: &str = "chatMessageId";

pub const MOVED_BY_CHATS: &str = "movedByChats";

pub fn acts_for_chat(facts: &Obj) -> Option<&str> {
    facts.get(CHAT_MESSAGE).and_then(Value::as_str).filter(|id| is_uuid(id)).or_else(|| started_by_chat(facts))
}

pub fn conversation_of_run<'a>(record_kind: Option<&str>, facts: &'a Obj) -> Option<&'a str> {
    facts.get("conversationId").and_then(Value::as_str).filter(|_| record_kind != Some("contact"))
}

pub fn input_shown(mut input: Value, step: &Value) -> Value {
    if let Some(input) = input.as_object_mut() {
        input.shift_remove("templateValues");
        if let Some(fields) = step.get(TEMPLATE_FIELDS).and_then(Value::as_object) {
            input.insert(TEMPLATE_FIELDS.to_owned(), json!(fields.values().collect::<Vec<_>>()));
        }
    }
    input
}

async fn send_plan(p: &Planning, step: &Value) -> Result<Plan, Error> {
    let row = &p.row;
    let definition = &p.pinned.definition;
    let facts = &p.facts;
    let linked = match linked_contact(&p.ctx, row, p.contact_id.as_deref(), step).await? {
        Ok(linked) => linked,
        Err(why) => return Ok(skip(why)),
    };
    let to: Option<(&str, Value)> = if let Some(contact) = linked {
        Some(("contactId", json!(contact)))
    } else if row.record_kind.as_deref() == Some("contact") {
        Some(("contactId", json!(row.record_id)))
    } else if let Some(conversation) = conversation_of_run(row.record_kind.as_deref(), facts) {
        Some(("conversationId", json!(conversation)))
    } else {
        p.contact_id.as_ref().map(|c| ("contactId", json!(c)))
    };
    let Some(to) = to else { return Err(refuse(contact_missing(p, "There is no Contact to send to.").await?, false)) };
    let channel = s(step, "channel").unwrap_or("");
    let address = s(step, "address").map(|a| js_trim(&render(a, &*p.values, true)).to_owned());
    if address.as_deref() == Some("") {
        let what = if channel == "email" { "email address" } else { "address" };
        return Err(refuse(format!("There is no {what} in {} to send to.", s(step, "address").unwrap_or("the field")), false));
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
    if let Some(html) = s(step, "html").filter(|_| email) {
        input.insert("html".into(), json!(render_html(html, &*p.values)));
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
    for key in ["templateId", "fallbackTemplateId"] {
        if let Some(id) = step.get(key).filter(|v| truthy(Some(v))) {
            input.insert(key.into(), id.clone());
        }
    }
    if let Some(variables) = step.get("variables").filter(|v| truthy(Some(v))) {
        let rendered: Map<String, Value> = variables.as_object().map(|vars| vars.iter().map(|(name, value)| (name.clone(), json!(fill_blank(value.as_str().unwrap_or(""), render_text(p, value.as_str().unwrap_or("")))))).collect()).unwrap_or_default();
        input.insert("variables".into(), Value::Object(rendered));
    }
    if let Some(id) = template_id.filter(|v| truthy(Some(v))) {
        input.insert("emailTemplateId".into(), id.clone());
    }
    if let Some(pin) = &pin {
        input.insert("emailTemplateVersion".into(), pin.get("version").cloned().unwrap_or(Value::Null));
    }
    if step.get(TEMPLATE_FIELDS).is_some() {
        let of_contact = load_fields(db_of(&p.ctx)?, &p.row.place(), Some("contact"), LoadFields::default()).await?;
        let names = MergeNames { custom_field_keys: of_contact.iter().map(|field| merge_key(&field.key)).collect(), ..MergeNames::default() };
        if let Some(values) = template_values(step, &*p.values, |field| (p.untrusted)(field), |field| knows_merge_field(field, &names, Some(false))) {
            input.insert("templateValues".into(), values);
        }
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
    let shown = input_shown(input.clone(), &step);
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
                return Ok(Done { refused: status == Some("failed"), input, output: message.clone(), message_id, ..plain(next.as_deref(), "skipped", Some(reason)) });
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
    Ok(Plan::Calls { calls: vec![call("conversations.send", answering(input, facts), key)], removes: None, done: Some(done) })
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
    let mut done = done_now(move |answers| Done { input: shown.clone(), output: answers.into_iter().next().unwrap_or(Value::Null), ..plain(next.as_deref(), "done", note.clone()) });
    if s(step, "kind") == Some("opportunity") {
        let (ctx, facts, contact_id, then) = (p.ctx.clone(), p.facts.clone(), contact_of(p).to_owned(), done);
        done = Arc::new(move |answers| {
            let (ctx, facts, contact_id, then) = (ctx.clone(), facts.clone(), contact_id.clone(), then.clone());
            Box::pin(async move {
                tie_appointment(&ctx, &facts, &contact_id, &opportunity_id_of(answers.first().unwrap_or(&Value::Null))).await?;
                then(answers).await
            })
        });
    }
    Ok(Plan::Calls { calls: list, removes: None, done: Some(done) })
}

async fn tie_appointment(ctx: &Ctx, facts: &Obj, contact_id: &str, opportunity_id: &str) -> Result<(), Error> {
    let Some(id) = facts.get("bookingId").filter(|id| id.is_string()) else { return Ok(()) };
    let CallResult::Ok { data: booking, .. } = ctx.tools().call("calendars.bookings.get", json!({ "id": id })).await? else { return Ok(()) };
    if booking["opportunityId"].is_null() && s(&booking, "contactId") == Some(contact_id) && s(&booking, "status") != Some("cancelled") {
        ctx.tools().call("calendars.bookings.update", json!({ "id": id, "opportunityId": opportunity_id })).await?;
    }
    Ok(())
}

struct Asked {
    unanswered: bool,
    reminded: bool,
    day: String,
}

impl Asked {
    fn of(booking: &Value, start: f64) -> Asked {
        let sent = |r: &Value| matches!(s(r, "status"), Some("sent" | "sending"));
        Asked {
            unanswered: s(booking, "status") == Some("booked"),
            reminded: booking["series"].is_null() && booking["reminders"].as_array().is_some_and(|all| all.iter().any(sent)),
            day: date_of(start as i64, s(booking, "timeZone").unwrap_or("UTC")).into_string(),
        }
    }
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

async fn in_turn(p: &Planning, step_id: &str, ids: &[String], had: Option<&str>) -> Result<Chosen, Error> {
    let Members { mut kept, note } = members(p, ids).await?;
    if kept.len() < 2 {
        return Ok(Chosen { user_id: kept.pop(), note });
    }
    let row = &p.row;
    let db = db_of(&p.ctx)?;
    let key = || vec![Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&row.workflow_id), Param::from(step_id)];
    let rows = if row.test {
        db.query("SELECT taken FROM workflow_turns WHERE sub_account_id = $1 AND account_id = $2 AND workflow_id = $3 AND step_id = $4", &key()).await?
    } else {
        db.query(
            "INSERT INTO workflow_turns (sub_account_id, account_id, workflow_id, step_id) VALUES ($1, $2, $3, $4)
             ON CONFLICT (sub_account_id, account_id, workflow_id, step_id) DO UPDATE SET taken = workflow_turns.taken RETURNING taken",
            &key(),
        )
        .await?
    };
    let mut taken = rows.first().map(|r| crate::js::strings(Some(&r.value("taken")))).unwrap_or_default();
    kept.sort_by_key(|id| taken.iter().position(|t| t == id).map_or(0, |at| at + 1));
    let next = usize::from(Some(kept[0].as_str()) == had);
    let user_id = kept.swap_remove(next);
    if !row.test {
        taken.retain(|id| *id != user_id && ids.contains(id));
        taken.push(user_id.clone());
        let mut values = key();
        values.push(Param::array(&taken));
        db.query("UPDATE workflow_turns SET taken = $5::uuid[] WHERE sub_account_id = $1 AND account_id = $2 AND workflow_id = $3 AND step_id = $4", &values).await?;
    }
    Ok(Chosen { user_id: Some(user_id), note })
}

async fn stand_ins(p: &Planning, step: &Value, owner: Option<String>) -> Result<(Vec<String>, &'static str), Error> {
    let (db, place) = (db_of(&p.ctx)?, p.row.place());
    let record = match &p.row.record_id {
        None => None,
        Some(id) => find_records(db, &place, std::slice::from_ref(id), false).await?.get(id).cloned(),
    };
    let steps = steps_of(&p.pinned.definition);
    let Some(written) = steps.iter().find(|one| id_of(one) == id_of(step)) else { return Ok((Vec::new(), "")) };
    let words: Vec<String> = ["title", "description"].iter().filter_map(|key| written.get(*key)).flat_map(merge_fields).collect();
    let contact_owner = p.contact.get("ownerId").and_then(Value::as_str).map(str::to_owned);
    let groups = [
        (Vec::from_iter(owner), "The Task went to the owner instead."),
        (Vec::from_iter(contact_owner), "The Task went to the owner instead."),
        (owners_and_admins(db, &place).await?, "The Task went to the business's Owner and Admins instead."),
    ];
    let of_record = |name: &str| ["contact.", "record."].iter().any(|of| name.trim_start().starts_with(of));
    for (at, (ids, said)) in groups.into_iter().enumerate() {
        let leads = at == 2;
        let mut able: Vec<String> = Vec::new();
        for id in members(p, &ids).await?.kept {
            let user = Principal::new(PrincipalKind::User, id.clone());
            let (Some(reader), Some(_)) = (reader_as(&p.ctx, user.clone(), "tasks.get").await?, reader_as(&p.ctx, user, "contacts.get").await?) else { continue };
            if let Some(record) = &record && !sees_record(&reader, &place, record).await? {
                continue;
            }
            let hides = merge_fields_hidden_from(&reader, &p.run, p.contact_id.as_deref()).await?;
            let hides_any = !reader.visibility.hidden_fields.is_empty();
            let sees_all = leads && !reader.visibility.only_assigned;
            if words.iter().all(|name| !hides_any && !hides(name) && (sees_all || of_record(name))) {
                able.push(id);
            }
        }
        able.truncate(50);
        if !able.is_empty() {
            return Ok((able, said));
        }
    }
    Ok((Vec::new(), ""))
}

async fn chosen_of(p: &Planning, step_id: &str, assignee: &Value, owner: Option<String>) -> Result<Chosen, Error> {
    if assignee.as_str() == Some("owner") {
        return Ok(Chosen { user_id: owner, note: None });
    }
    if let Some(user_id) = assignee.as_object().filter(|a| a.contains_key("userId")).map(|a| a.get("userId").and_then(Value::as_str).map(str::to_owned)) {
        return Ok(Chosen { user_id, note: None });
    }
    let row = &p.row;
    let last = db_of(&p.ctx)?
        .query(
            "SELECT coalesce(l.entry #>> '{input,assigneeIds,0}', l.entry #>> '{input,assigneeId}') AS had
               FROM workflow_enrollments e CROSS JOIN LATERAL jsonb_array_elements(e.log) WITH ORDINALITY AS l(entry, n)
              WHERE e.sub_account_id = $1 AND e.account_id = $2 AND e.workflow_id = $3 AND e.record_id = $5 AND NOT e.test AND l.entry ->> 'stepId' = $4 AND l.entry ? 'input'
              ORDER BY e.started_at DESC, l.n DESC LIMIT 1",
            &[Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&row.workflow_id), Param::from(step_id), Param::from(row.record_id.clone())],
        )
        .await?;
    let had = last.first().and_then(|r| r.str("had"));
    in_turn(p, step_id, &crate::js::strings(assignee.get("turns")), had.as_deref()).await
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
    let contact_id = contact_of(p);
    match s(step, "kind").unwrap_or("") {
        "task" => {
            let assignee = step.get("assignee").unwrap_or(&Value::Null);
            let otherwise = s(step, "otherwise").filter(|id| assignee.as_str() == Some("owner") && !id.is_empty()).map(str::to_owned);
            let mut chosen = chosen_of(p, &step_id, assignee, owner.clone()).await?;
            if chosen.user_id.is_none() && chosen.note.is_none() && otherwise.is_some() {
                chosen = Chosen { user_id: otherwise, note: Some("The Record has no owner, so the Task went to the User chosen for that.".to_owned()) };
            }
            if chosen.user_id.is_none() && chosen.note.is_none() {
                return Err(refuse(NO_OWNER.to_owned(), false));
            }
            let Members { mut kept, note } = members(p, chosen.user_id.as_slice()).await?;
            if kept.is_empty() {
                let left = note.or(chosen.note).unwrap_or_default();
                let (stand_ins, who) = stand_ins(p, step, owner).await?;
                if stand_ins.is_empty() {
                    return Err(refuse(left, false));
                }
                (kept, chosen.note) = (stand_ins, Some(format!("{left} {who}")));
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
            let Members { kept, note } = members(p, chosen.user_id.as_slice()).await?;
            let action = s(step, "action");
            let message = if action == Some("sms") { s(step, "message").map(|m| json!(render_text(p, m))) } else { None };
            let input = obj(vec![
                ("contactId", Some(json!(contact_id))),
                ("kind", step.get("action").cloned()),
                ("message", message),
                ("assigneeId", kept.first().map(|k| json!(k))),
                ("workflowId", Some(json!(row.workflow_id))),
                ("enrollmentId", Some(json!(row.id))),
            ]);
            Ok(with_note(vec![bare("conversations.manual-actions.create", input)], chosen.note.or(note)))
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
                    return Err(refuse(note.unwrap_or_else(|| "The step names no one.".to_owned()), true));
                }
                let tool = if action == "add-followers" { "records.followers.add" } else { "records.followers.remove" };
                return Ok(with_note(vec![bare(tool, json!({ "recordId": record_id, "userIds": kept }))], note));
            }
            if truthy(step.get("keepExisting")) && owner.is_some() {
                return Ok(Action::Skip("The Record already has an owner, and the step keeps it.".to_owned()));
            }
            if owner.is_some() && came_by_merge(db_of(ctx)?, &row.account_id, &row.id, row.record_id.as_deref().unwrap_or("")).await? {
                return Ok(Action::Skip("This run came with a merged Contact, so the owner stays.".to_owned()));
            }
            let had = match &owner {
                Some(owner) if owner_was_given(db_of(ctx)?, &row.account_id, row.record_id.as_deref().unwrap_or(""), owner).await? => Some(owner.as_str()),
                _ => None,
            };
            let chosen = in_turn(p, &step_id, &user_ids, had).await?;
            let Some(user_id) = chosen.user_id else {
                return Err(refuse(chosen.note.unwrap_or_else(|| "The step names no one to own the Record.".to_owned()), true));
            };
            Ok(with_note(vec![bare("records.owner.set", json!({ "recordId": record_id, "ownerId": user_id }))], chosen.note))
        }
        "opportunity" => {
            let several = truthy(step.get("allowSeveral")) || truthy(p.pinned.definition.get("settings").and_then(|s| s.get("allowMultipleOpportunities")));
            let staged = first_stage_of(ctx, step, several).await?;
            let (tool, input) = opportunity_call(&staged, Some(contact_id), &p.contact, &*p.values, several);
            let deal = if several { None } else { opportunity_started(ctx, &p.facts, contact_of_run(&p.row.record_kind, &p.row.record_id)).await? };
            if let Some(deal) = deal.filter(|deal| deal.get("pipelineId") == step.get("pipelineId")) {
                return Ok(changes_deal(&deal, step, input));
            }
            if !several {
                let here = step.get("pipelineId").map(|id| ("pipelineId".to_owned(), id.clone())).into_iter().collect();
                match opportunity_on(ctx, contact_id, here, Some("open")).await {
                    Ok((_, TheirDeal::One(deal))) if s(&deal, "contactId") != Some(contact_id) => return Ok(changes_deal(&deal, step, input)),
                    Ok((_, TheirDeal::Several)) => return Err(refuse(ON_SEVERAL, false)),
                    Err(error) if Refused::of(&error).is_none() => return Err(error),
                    _ => {}
                }
            }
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
            let mut book = Map::new();
            if let Some(calendar) = step.get("calendarId") {
                book.insert("calendarId".into(), calendar.clone());
            }
            book.insert("contactId".into(), json!(contact_id));
            if s(step, "when") == Some("given") {
                let said = s(step, "start").map(|start| js_trim(&render(start, &*p.values, true)).to_owned()).unwrap_or_default();
                match booking_start(&said) {
                    BookingStart::Problem(problem) => return Err(refuse(format!("The time to book {problem}, so no appointment was booked."), false)),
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
                    return Err(refuse("The Calendar has no open time in the next 60 days, so no appointment was booked.", true));
                };
                book.insert("start".into(), next.get("start").cloned().unwrap_or(Value::Null));
            }
            let book = bare("calendars.bookings.create", Value::Object(book));
            let Some(status) = s(step, "status").map(str::to_owned) else { return Ok(with_note(vec![book], None)) };
            if status.to_lowercase() == "booked" {
                return Ok(with_note(vec![book], None));
            }
            if !status_here(ctx, &status).await? {
                return Err(refuse(format!("\"{status}\" is no appointment status here any more, so no appointment was booked. Choose another in the step."), true));
            }
            let then = status.clone();
            let update = StepCall { after: after(move |answers| json!({ "id": answer_id(answers.first()), "status": then })), ..bare("calendars.bookings.update", json!({ "status": status })) };
            Ok(with_note(vec![book, update], None))
        }
        "appointment-status" => {
            let mut target = Map::new();
            let started_by = (p.values)(TRIGGER_BOOKING, None).filter(|v| !v.is_null() && s(step, "appointment") == Some("trigger"));
            if started_by.is_some() {
                let id = trigger_booking(ctx, row.record_kind.as_deref(), row.record_id.as_deref(), started_by.as_ref(), TRIGGER_BOOKING_NONE, TRIGGER_BOOKING_NO_CONTACT).await?;
                target.insert("id".into(), json!(id));
                if let Some(occurrence) = (p.values)("trigger.occurrenceDate", None).and_then(|o| o.as_str().map(str::to_owned)).filter(|o| OCCURRENCE_DATE.is_match(o)) {
                    target.insert("occurrenceDate".into(), json!(occurrence));
                }
            } else {
                if p.contact_id.is_none() {
                    return Err(refuse(NO_CONTACT, false));
                }
                let calendar = step.get("calendarId");
                let mut ask = Map::new();
                ask.insert("contactId".into(), json!(contact_id));
                ask.insert("filter".into(), json!("upcoming"));
                ask.insert("limit".into(), json!(50));
                if let Some(calendar) = calendar {
                    ask.insert("calendarIds".into(), json!([calendar]));
                }
                let mut listed = Value::Null;
                if let Some(deal) = p.facts.get("opportunityId").filter(|id| id.is_string()) {
                    let mut theirs = ask.clone();
                    theirs.remove("contactId");
                    theirs.insert("opportunityId".into(), deal.clone());
                    listed = data_of(ctx.tools().call("calendars.bookings.list", Value::Object(theirs)).await?)?;
                }
                if listed["bookings"].as_array().is_none_or(Vec::is_empty) {
                    listed = data_of(ctx.tools().call("calendars.bookings.list", Value::Object(ask)).await?)?;
                }
                let now = ctx.now() as f64;
                let parsed = |v: Option<&Value>| v.and_then(Value::as_str).and_then(madops_base::js::date_parse).map_or(f64::NAN, |at| at as f64);
                let mut coming: Vec<(f64, Value, Option<Value>, Asked)> = Vec::new();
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
                    if let Some((id, start, occurrence)) = found {
                        coming.push((start, id, occurrence, Asked::of(&booking, start)));
                    }
                }
                coming.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                let confirms = s(step, "status").is_some_and(|status| status.to_lowercase() == "confirmed");
                if let Some(first) = coming.first().map(|c| c.3.day.clone()).filter(|_| confirms) {
                    let asked: Vec<_> = coming.iter().filter(|c| c.3.unanswered && (c.3.reminded || c.3.day == first)).collect();
                    if asked.len() > 1 {
                        let of = |(_, id, occurrence, _): &(f64, Value, Option<Value>, Asked)| {
                            let mut one = obj(vec![("id", Some(id.clone())), ("status", step.get("status").cloned())]);
                            if let (Some(date), Some(one)) = (occurrence, one.as_object_mut()) {
                                one.insert("occurrenceDate".into(), date.clone());
                            }
                            bare("calendars.bookings.update", one)
                        };
                        let note = format!("Confirmed {} appointments: those a reminder went out for, and any on the same day.", asked.len());
                        return Ok(with_note(asked.into_iter().map(of).collect(), Some(note)));
                    }
                }
                let same_time = matches!(coming.as_slice(), [first, second, ..] if first.0 == second.0);
                let Some((_, id, occurrence, _)) = coming.into_iter().next() else {
                    let on = if calendar.is_none() { "" } else { " on that Calendar" };
                    return Ok(Action::Skip(format!("The Contact has no upcoming appointment{on}.")));
                };
                if same_time {
                    return Err(refuse("The Contact's next appointments start at the same time, so it is unclear which one is meant. None was changed.", false));
                }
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
            let today = place_today(db_of(ctx)?, &row.place(), ctx.now()).await?;
            let day = |days: f64| add_days(&today, days as i64);
            let channels = step.get("channels").cloned();
            let due = step.get("dueInDays").and_then(Value::as_f64);
            let document = s(step, "document");
            if document == Some("estimate") {
                let then = channels.clone();
                let create = bare("payments.estimates.create", json!({ "contactIds": [contact_id], "lines": lines, "expiresOn": day(due.unwrap_or(30.0)) }));
                let send = StepCall {
                    after: after(move |answers| obj(vec![("id", Some(json!(answer_id(answers.first())))), ("channels", then.clone())])),
                    ..bare("payments.estimates.send", obj(vec![("channels", channels)]))
                };
                return Ok(with_note(vec![create, send], None));
            }
            if document != Some("invoice") {
                return Err(refuse("A recurring invoice is not sent from a workflow yet.", true));
            }
            let then = channels.clone();
            let create = bare("payments.invoices.create", obj(vec![("contactId", Some(json!(contact_id))), ("lines", Some(json!(lines))), ("dueOn", due.map(|d| json!(day(d))))]));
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

pub async fn statuses_here(ctx: &Ctx) -> Result<Vec<String>, Error> {
    let listed = data_of(ctx.tools().call("calendars.statuses.list", json!({})).await?)?;
    let names = listed.get("statuses").and_then(Value::as_array).into_iter().flatten().filter_map(|st| s(st, "name"));
    Ok(names.filter(|name| *name != "held" && *name != "cancelled").map(str::to_owned).collect())
}

async fn status_here(ctx: &Ctx, status: &str) -> Result<bool, Error> {
    Ok(statuses_here(ctx).await?.iter().any(|name| name.to_lowercase() == status.to_lowercase()))
}

fn changes_deal(deal: &Value, step: &Value, mut input: Value) -> Action {
    let id = deal.get("id").cloned();
    let with = |key: &str| step.get(key).map(|value| obj(vec![("id", id.clone()), (key, Some(value.clone()))]));
    let mut calls: Vec<StepCall> = with("stageId").map(|to| bare("opportunities.move", to)).into_iter().collect();
    if let Some(fields) = input.as_object_mut() {
        fields.retain(|key, _| ["name", "value", "ownerId", "source"].contains(&key.as_str()));
        if !fields.is_empty() {
            fields.insert("id".into(), json!(id));
            calls.push(bare("opportunities.update", input));
        }
    }
    calls.extend(with("status").map(|to| bare("opportunities.status.set", to)));
    if calls.is_empty() { Action::Skip("The Opportunity is in this pipeline already.".to_owned()) } else { with_note(calls, None) }
}

async fn opportunity_known(p: &Planning, pipeline: Option<&Value>) -> Result<Result<Option<Value>, &'static str>, Error> {
    let record = p.row.record_id.clone().filter(|_| p.row.record_kind.as_deref() == Some("opportunity"));
    let named = record.or_else(|| p.facts.get("opportunityId").and_then(Value::as_str).map(str::to_owned));
    let booking = match &named {
        None => booking_said(&p.ctx, &p.facts, contact_of_run(&p.row.record_kind, &p.row.record_id)).await?.map(data_of),
        Some(_) => None,
    };
    let started = named.or_else(|| booking.as_ref()?.as_ref().ok().and_then(|said| s(said, "opportunityId")).map(str::to_owned));
    let steps = p.pinned.definition.get("steps").and_then(Value::as_array);
    let made = steps
        .into_iter()
        .flatten()
        .rev()
        .filter(|step| s(step, "kind") == Some("opportunity") && s(step, "action") != Some("remove") && step.get("pipelineId") == pipeline)
        .filter_map(|step| (p.values)(&format!("steps.{}", id_of(step)), None))
        .map(|output| opportunity_id_of(&output))
        .find(|id| !id.is_empty());
    let mut gone = false;
    for id in [started, made].into_iter().flatten() {
        match data_of(p.ctx.tools().call("opportunities.get", json!({ "id": id })).await?) {
            Ok(deal) if deal.get("pipelineId") == pipeline => return Ok(Ok(Some(deal))),
            Ok(_) => {}
            Err(error) if Refused::of(&error).is_some_and(|refused| refused.code == "not_found") => gone = true,
            Err(error) => return Err(error),
        }
    }
    if gone {
        return Err(refuse("The Opportunity this run is about is in the trash or out of the publisher's reach, so none was removed.", false));
    }
    match booking {
        Some(Err(error)) if Refused::of(&error).is_none() => Err(error),
        Some(Err(_)) => Err(refuse("The appointment this run is about can't be opened, so no Opportunity was removed.", false)),
        Some(Ok(said)) if said["theirs"] == false => Err(refuse("The appointment this run is about was given to another Contact, so no Opportunity was removed.", false)),
        Some(Ok(said)) if said["opportunityGone"] == true => Ok(Err("The visit's Opportunity is in the trash already or out of the publisher's reach, so none was removed.")),
        _ => Ok(Ok(None)),
    }
}

async fn remove_opportunities(p: &Planning, step: &Value) -> Result<Plan, Error> {
    let next = next_of(step);
    let contact_id = contact_of(p);
    let find = obj(vec![
        ("pipelineId", step.get("pipelineId").cloned()),
        ("filter", Some(opportunities_by("contactId", contact_id, None))),
        ("limit", Some(json!(MOST_REMOVED))),
        ("count", Some(json!(false))),
    ]);
    let found: Vec<Value> = match opportunity_known(p, step.get("pipelineId")).await? {
        Err(reason) => return Ok(Plan::Skip(reason.to_owned())),
        Ok(Some(own)) => vec![own],
        Ok(None) => data_of(p.ctx.tools().call("opportunities.list", find.clone()).await?)?.get("opportunities").and_then(Value::as_array).cloned().unwrap_or_default(),
    };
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

pub fn contact_of_run<'a>(kind: &Option<String>, id: &'a Option<String>) -> Option<&'a str> {
    id.as_deref().filter(|_| kind.as_deref() == Some("contact"))
}

async fn opportunity_id_started(ctx: &Ctx, facts: &Obj, contact_id: Option<&str>) -> Result<Option<String>, Error> {
    if let Some(id) = facts.get("opportunityId").and_then(Value::as_str) {
        return Ok(Some(id.to_owned()));
    }
    Ok(match booking_said(ctx, facts, contact_id).await? {
        Some(CallResult::Ok { data, .. }) => s(&data, "opportunityId").map(str::to_owned),
        _ => None,
    })
}

async fn booking_said(ctx: &Ctx, facts: &Obj, contact_id: Option<&str>) -> Result<Option<CallResult>, Error> {
    let Some(booking) = facts.get("bookingId").filter(|id| id.is_string()) else { return Ok(None) };
    let mut asked = json!({ "bookingId": booking });
    if let Some(contact_id) = contact_id {
        asked["contactId"] = json!(contact_id);
    }
    Ok(Some(ctx.tools().call("calendars.bookings.said", asked).await?))
}

pub async fn opportunity_started(ctx: &Ctx, facts: &Obj, contact_id: Option<&str>) -> Result<Option<Value>, Error> {
    let Some(id) = opportunity_id_started(ctx, facts, contact_id).await? else { return Ok(None) };
    Ok(match ctx.tools().call("opportunities.get", json!({ "id": id })).await? {
        CallResult::Ok { data, .. } => Some(data),
        CallResult::Err(_) => None,
    })
}

pub enum TheirDeal {
    None,
    One(Value),
    Several,
}

pub const ON_SEVERAL: &str = "The Contact has no Opportunity of their own here and was added to several others, so none was taken.";

pub async fn opportunity_on(ctx: &Ctx, contact_id: &str, within: Map<String, Value>, status: Option<&str>) -> Result<(Value, TheirDeal), Error> {
    let mut input = within;
    input.insert("count".into(), json!(false));
    for (field, most) in [("contactId", 1), ("linked.contact", 2)] {
        input.insert("filter".into(), opportunities_by(field, contact_id, status));
        input.insert("limit".into(), json!(most));
        let listed = data_of(ctx.tools().call("opportunities.list", Value::Object(input.clone())).await?)?;
        match listed["opportunities"].as_array().map(Vec::as_slice) {
            Some([one]) => return Ok((Value::Object(input), TheirDeal::One(one.clone()))),
            Some([_, _, ..]) => return Ok((Value::Object(input), TheirDeal::Several)),
            _ => {}
        }
    }
    Ok((Value::Object(input), TheirDeal::None))
}

fn opportunities_by(field: &str, contact_id: &str, status: Option<&str>) -> Value {
    let contact = json!({ "field": field, "op": "is", "value": contact_id });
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

pub async fn targets_of(ctx: &Ctx, row: &PlanRow, contact_id: Option<&str>, target: Option<&Value>) -> Result<Vec<(String, String)>, Error> {
    let linked = target.and_then(Value::as_object).and_then(|t| t.get("linked")).cloned();
    let (Some(record_id), Some(record_kind)) = (&row.record_id, &row.record_kind) else { return Ok(Vec::new()) };
    let Some(linked) = linked.filter(|l| truthy(Some(l))) else { return Ok(vec![(record_id.clone(), record_kind.clone())]) };
    let read = ctx.tools().call("records.links.list", json!({ "recordId": record_id })).await?;
    let links = data_of(read)?;
    let list = links.get("links").and_then(Value::as_array).cloned().unwrap_or_default();
    let theirs = contact_id.filter(|_| record_kind != "contact" && linked.get("labelId").is_none() && linked.get("kind").and_then(Value::as_str) == Some("contact"));
    let mut out: Vec<(String, String)> = theirs.map(|id| (id.to_owned(), "contact".to_owned())).into_iter().collect();
    for other in list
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
    {
        if !out.contains(&other) {
            out.push(other);
        }
    }
    Ok(out)
}

pub async fn none_linked(ctx: &Ctx, place: &Place, step: &Value, to: &str) -> String {
    let hidden = match step.pointer("/target/linked/kind").and_then(Value::as_str) {
        Some(kind) => hidden_kind_module(ctx, place, kind).await.is_ok_and(|module| module.is_some()),
        None => false,
    };
    if hidden { "The Role this workflow was published with may not see that kind of Record.".to_owned() } else { format!("There is no linked Record to {to}.") }
}

pub async fn linked_contact(ctx: &Ctx, row: &PlanRow, own: Option<&str>, step: &Value) -> Result<Result<Option<String>, &'static str>, Error> {
    let Some(to) = step.get("to").filter(|to| to.get("linked").is_some()) else { return Ok(Ok(None)) };
    let own_will_do = row.record_kind.as_deref() != Some("contact") && to.pointer("/linked/labelId").is_none();
    if own_will_do && own.is_some() {
        return Ok(Ok(None));
    }
    let mut linked = targets_of(ctx, row, None, Some(to)).await?;
    linked.retain(|(_, kind)| kind == "contact");
    linked.sort();
    linked.dedup();
    Ok(match linked.as_slice() {
        [(id, _)] => Ok(Some(id.clone())),
        [] if own_will_do => Ok(None),
        [] => Err("There is no linked Contact to send to."),
        _ => Err("Several linked Contacts match. Choose a link label that only one of them has."),
    })
}

pub async fn run_contact(ctx: &Ctx, row: &PlanRow, facts: &Obj) -> Result<Option<String>, Error> {
    if row.record_kind.as_deref() == Some("contact") {
        return Ok(row.record_id.clone());
    }
    Ok(record_contact(ctx, row).await?.or_else(|| facts.get("contactId").and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_owned)))
}
