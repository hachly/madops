// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::context::{CallResult, Caller, Ctx, NestedCallOptions};
use madops_base::error::{Error, ErrorCode, fields_in_words};
use madops_base::js::date_parse;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::record::{ID, LoadFields, Place, FieldDef, Fitting, LeftOut, apply_values, call_fitting, db_of, describes, field_label, filled_values, find_records, hidden_keys, json_object, left_out_words, load_fields, place_money_text, writes_nothing};
use madops_base::shared::js::number;
use madops_base::schema::Schema;
use madops_base::shared::wall_clock::{is_local_date, is_local_time};
use madops_base::tool::{SensitiveKind, Tool};
use madops_base::z::js_trim;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::definition::{SLACK_POST, StepValues, merge_fields, render, render_fields};
use madops_base::record::contact_display_name;
use madops_base::record::merge::MergeSpot;
use madops_base::record::merge_fields::merge_text;
use madops_base::record::util::place_of;
use crate::enrollments::EnrollmentRow;
use crate::js::Obj;
use crate::store::invalid;
use crate::program::{HELD, STEP_APPROVAL_TOOL};

const LOGGED_AND_ON: [ErrorCode; 3] = [ErrorCode::Forbidden, ErrorCode::NotFound, ErrorCode::InvalidInput];

const REFUSED_MARK: &str = "\u{1}workflows.refused\u{1}";
const WALLET_MARK: &str = "\u{1}workflows.wallet-refused\u{1}";

#[derive(Clone, Debug, PartialEq)]
pub struct Refused {
    pub message: String,
    pub setup: bool,
    pub code: String,
}

impl Refused {
    pub fn into_error(self) -> Error {
        Error::other(format!("{REFUSED_MARK}{}", json!({ "message": self.message, "setup": self.setup, "code": self.code })))
    }

    pub fn of(error: &Error) -> Option<Refused> {
        let Error::Other(text) = error else { return None };
        let rest = text.strip_prefix(REFUSED_MARK)?;
        let held: Value = serde_json::from_str(rest).ok()?;
        Some(Refused {
            message: held.get("message").and_then(Value::as_str).unwrap_or("").to_owned(),
            setup: held.get("setup") == Some(&Value::Bool(true)),
            code: held.get("code").and_then(Value::as_str).unwrap_or("").to_owned(),
        })
    }
}

pub fn refuse(message: impl Into<String>, setup: bool) -> Error {
    Refused { message: message.into(), setup, code: ErrorCode::InvalidInput.as_str().to_owned() }.into_error()
}

pub struct WalletRefused {
    pub code: Option<String>,
    pub message: String,
}

impl WalletRefused {
    fn into_error(self) -> Error {
        Error::other(format!("{WALLET_MARK}{}", json!([self.code, self.message])))
    }

    pub fn of(error: &Error) -> Option<WalletRefused> {
        let Error::Other(text) = error else { return None };
        let (code, message) = serde_json::from_str(text.strip_prefix(WALLET_MARK)?).ok()?;
        Some(WalletRefused { code, message })
    }
}

const NOT_FOUND: &str = "Not found: what this step names was deleted, or this workflow may not see it.";

pub fn data_of(result: CallResult) -> Result<Value, Error> {
    let error = match result {
        CallResult::Ok { data, .. } => return Ok(data),
        CallResult::Err(error) => error,
    };
    if error.code == ErrorCode::QuotaExceeded {
        return Err(WalletRefused { code: error.reason, message: error.message }.into_error());
    }
    if LOGGED_AND_ON.contains(&error.code) && error.waits_for.is_none() {
        let own: Vec<_> = error.fields.clone().unwrap_or_default().into_iter().filter(|f| f.message != error.message).collect();
        let fields = if own.is_empty() { None } else { fields_in_words(&error.message, &own) };
        let message = match fields {
            None if error.message == "Not found." => NOT_FOUND.to_owned(),
            None => error.message.clone(),
            Some(fields) => format!("{} {}", error.message, fields),
        };
        return Err(Refused { message, setup: error.setup == Some(true), code: error.code.as_str().to_owned() }.into_error());
    }
    Err(error.into())
}

pub const WALLET_RETRY_MS: i64 = 10 * 60_000;

pub fn wallet_wait(step_id: &str, code: Option<&str>, reason: &str, now: i64) -> Done {
    let until = iso_ms(now + WALLET_RETRY_MS);
    Done {
        waiting: json!({ "kind": "problem", "until": until, "code": code, "reason": reason, "requestId": null }),
        until: Some(until),
        engine_branch: Some(HELD.wait.to_owned()),
        ..plain(Some(step_id), "waiting", Some(reason.to_owned()))
    }
}

const RECORD_TOOLS: [(&str, &str); 5] = [("contacts", "contact"), ("companies", "company"), ("opportunities", "opportunity"), ("tasks", "task"), ("tickets", "ticket")];

async fn written_kind(ctx: &Ctx, place: &Place, tool: &str, input: &Value) -> Result<Option<String>, Error> {
    let Some((group, "create" | "update" | "upsert")) = tool.rsplit_once('.') else { return Ok(None) };
    if !input["fields"].is_object() && group != "opportunities" {
        return Ok(None);
    }
    let given = |key: &str| input[key].as_str().map(str::to_owned);
    Ok(match (group, given("objectId")) {
        ("records", _) => given("kind"),
        ("custom-objects.records", Some(object)) => Some(format!("custom:{object}")),
        ("custom-objects.records", None) => match given("id").filter(|id| ID.parse(&json!(id)).is_ok()) {
            Some(id) => find_records(db_of(ctx)?, place, std::slice::from_ref(&id), false).await?.get(&id).map(|found| found.kind.clone()),
            None => None,
        },
        _ => RECORD_TOOLS.iter().find(|(tools, _)| *tools == group).map(|(_, kind)| (*kind).to_owned()),
    })
}

#[derive(Default)]
pub struct Filled {
    pub input: Value,
    pub unsaved: Vec<String>,
}

pub fn joined(unsaved: &[String]) -> Option<String> {
    (!unsaved.is_empty()).then(|| unsaved.join(" "))
}

fn in_words(defs: &[FieldDef], left_out: &[LeftOut]) -> Vec<String> {
    left_out.iter().map(|l| left_out_words(&field_label(defs, &l.field), &json!({ "written": l.written, "why": l.why }))).collect()
}

pub async fn filled_call(ctx: &Ctx, tool: &str, mut input: Value, found_by: Option<&str>) -> Result<Filled, Error> {
    let as_is = |input| Ok(Filled { input, unsaved: Vec::new() });
    let Some(sub_account_id) = ctx.tenant.sub_account_id.clone() else { return as_is(input) };
    let place = Place::new(sub_account_id, ctx.tenant.account_id.clone());
    let Some(kind) = written_kind(ctx, &place, tool, &input).await? else { return as_is(input) };
    let db = db_of(ctx)?;
    let defs = load_fields(db, &place, Some(&kind), LoadFields::default()).await?;
    let hidden = hidden_keys(&defs, &ctx.visibility);
    let mut fields = filled_values(&defs, &json_object(&input["fields"]));
    let mut left_out: Vec<LeftOut> = Vec::new();
    let mut refused = None;
    let known: Vec<String> = fields.keys().filter(|key| !hidden.contains(*key) && defs.iter().any(|d| &d.key == *key)).cloned().collect();
    for field in known {
        let given = JsonObject::from_iter([(field.clone(), fields[&field].clone())]);
        if let Err(error) = apply_values(&defs, &JsonObject::new(), &given, &hidden, "fields") {
            if !describes(&format!("fields.{field}"), found_by) {
                data_of(CallResult::Err(error.clone()))?;
            }
            left_out.push(LeftOut { written: fields.shift_remove(&field).unwrap_or(Value::Null), field, why: error.message.clone() });
            refused.get_or_insert(error);
        }
    }
    if kind == "opportunity" {
        let own = if tool.starts_with("records.") { &mut fields } else { input.as_object_mut().unwrap_or(&mut fields) };
        for key in ["value", "expectedCloseDate"] {
            if own.get(key).and_then(Value::as_str).is_some_and(|text| js_trim(text).is_empty()) {
                own.shift_remove(key);
            }
        }
        if let Some(text) = own.get("value").and_then(Value::as_str).filter(|text| !number(text).is_finite()).map(str::to_owned)
            && let money = place_money_text(db, &place, None).await?
            && let Ok(micros) = money.read(&text)
        {
            own.insert("value".into(), json!({ "amountMicros": micros, "currency": money.currency }));
        } else if own.get("value").is_some_and(|value| value.is_number() || value.is_string()) {
            let error = invalid("value", "Value is an amount of money: give it with its currency.");
            if !describes("value", found_by) {
                data_of(CallResult::Err(error.clone()))?;
            }
            left_out.push(LeftOut { field: "value".to_owned(), written: own.shift_remove("value").unwrap_or(Value::Null), why: error.message.clone() });
            refused.get_or_insert(error);
        }
    }
    if input["fields"].is_object() {
        input["fields"] = Value::Object(fields);
    }
    if let Some(error) = refused
        && input.as_object().is_some_and(writes_nothing)
    {
        data_of(CallResult::Err(error))?;
    }
    Ok(Filled { input, unsaved: in_words(&defs, &left_out) })
}

fn writes_record(tool: &str) -> bool {
    tool.rsplit_once('.').is_some_and(|(group, verb)| ["create", "update", "upsert"].contains(&verb) && (["records", "custom-objects.records"].contains(&group) || RECORD_TOOLS.iter().any(|(tools, _)| *tools == group)))
}

pub async fn call_tool_fitting(tools: &Caller, name: &str, input: Value, found_by: Option<&str>, options: NestedCallOptions) -> Result<(Value, Vec<String>), Error> {
    match input {
        Value::Object(input) if writes_record(name) => {
            let Fitting { result, left_out } = call_fitting(tools, name, input, found_by, options).await?;
            Ok((data_of(result)?, in_words(&[], &left_out)))
        }
        input => Ok((data_of(tools.call_with(name, input, options).await?)?, Vec::new())),
    }
}

pub fn visitor_keys_written(keys: &[String], input: &Value) -> Option<Vec<String>> {
    let kept: Vec<String> = keys.iter().filter(|key| key.strip_prefix("fields.").is_none_or(|field| input["fields"].get(field).is_some())).cloned().collect();
    Some(kept).filter(|kept| !kept.is_empty())
}

pub async fn act(ctx: &Ctx, name: &str, input: Value, key: &str, sensitive: Option<(SensitiveKind, String)>, visitor_field_keys: Option<&[String]>) -> Result<Value, Error> {
    Ok(act_fitting(ctx, name, input, None, key, sensitive, visitor_field_keys).await?.0)
}

pub async fn act_fitting(ctx: &Ctx, name: &str, input: Value, found_by: Option<&str>, key: &str, sensitive: Option<(SensitiveKind, String)>, visitor_field_keys: Option<&[String]>) -> Result<(Value, Vec<String>), Error> {
    let Filled { input, mut unsaved } = filled_call(ctx, name, input, found_by).await?;
    let options = NestedCallOptions {
        key: Some(key.to_owned()),
        as_own_action: true,
        sensitive,
        visitor_field_keys: visitor_field_keys.and_then(|keys| visitor_keys_written(keys, &input)),
        ..NestedCallOptions::default()
    };
    let (data, more) = call_tool_fitting(&ctx.tools(), name, input, found_by, options).await?;
    unsaved.extend(more);
    Ok((data, unsaved))
}

pub fn visitor_keys_in_input(input: &Obj, rendered: &Value, untrusted: &dyn Fn(&str) -> bool) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    for (key, template) in input {
        if key == "fields" && template.is_object() {
            for (field, value) in template.as_object().into_iter().flatten() {
                if merge_fields(value).iter().any(|n| untrusted(n)) {
                    result.push(format!("fields.{field}"));
                }
            }
        } else if key != "id" && merge_fields(template).iter().any(|n| untrusted(n)) {
            if key != "fields" {
                result.push(key.clone());
            } else if let Some(Value::Object(fields)) = rendered.get("fields") {
                for field in fields.keys() {
                    result.push(format!("fields.{field}"));
                }
            }
        }
    }
    result
}

pub fn looked_up_by(step: &Value) -> &str {
    let field = step["by"]["field"].as_str().unwrap_or("");
    field.strip_prefix("fields.").unwrap_or(field)
}

pub async fn find_create_search(ctx: &Ctx, step: &Value, values: &(dyn Fn(&str, Option<&MergeSpot>) -> Option<Value> + Send + Sync)) -> Result<(String, Value), Error> {
    let by = step.get("by").cloned().unwrap_or(Value::Null);
    let field = by.get("field").and_then(Value::as_str).unwrap_or("").to_owned();
    let kind = step.get("recordKind").and_then(Value::as_str).unwrap_or("");
    let mut value = js_trim(&render(by.get("value").and_then(Value::as_str).unwrap_or(""), values, true)).to_owned();
    let given = render_fields(&by["value"], values);
    if given.get("amountMicros").is_some() {
        let defs = load_fields(db_of(ctx)?, &place_of(&ctx.tenant)?, Some(kind), LoadFields::default()).await?;
        value = filled_values(&defs, &json_object(&json!({ field.as_str(): given }))).get(&field).and_then(|v| merge_text(v, None)).unwrap_or(value);
    }
    Ok((value.clone(), json!({ "kind": step.get("recordKind").cloned().unwrap_or(Value::Null), "equals": { field: value }, "limit": 2 })))
}

pub async fn find_create(ctx: &Ctx, enrolled_id: Option<&str>, step: &Value, values: &(dyn Fn(&str, Option<&MergeSpot>) -> Option<Value> + Send + Sync)) -> Result<Done, Error> {
    let branches: Vec<Value> = step.get("branches").and_then(Value::as_array).cloned().unwrap_or_default();
    let step_id = step.get("id").and_then(Value::as_str).unwrap_or("");
    let step_next = step.get("next").and_then(Value::as_str).map(str::to_owned);
    let record_kind = step.get("recordKind").and_then(Value::as_str).unwrap_or("").to_owned();
    let by_field = step.get("by").and_then(|b| b.get("field")).and_then(Value::as_str).unwrap_or("").to_owned();
    let ended = |outcome: &str, reason: Option<String>, id: Option<&str>, input: Value, output: Value| -> Done {
        let branch = id.and_then(|id| branches.iter().find(|b| b.get("id").and_then(Value::as_str) == Some(id)));
        let taken = branch.or(if outcome == "skipped" { branches.first() } else { None });
        Done {
            outcome: if branch.is_some() { "branched".to_owned() } else { outcome.to_owned() },
            reason,
            branch: taken.and_then(|t| t.get("id")).and_then(Value::as_str).map(str::to_owned),
            input,
            output,
            next: match taken {
                Some(t) => t.get("next").and_then(Value::as_str).map(str::to_owned),
                None => step_next.clone(),
            },
            ..Done::default()
        }
    };
    let (value, search) = find_create_search(ctx, step, values).await?;
    if value.is_empty() {
        return Ok(ended("skipped", Some(format!("There is nothing to search by: {by_field} is empty.")), None, Value::Null, Value::Null));
    }
    let attempt: Result<Done, Error> = async {
        let found = data_of(ctx.tools().call("records.search", search.clone()).await?)?;
        if found.get("count").and_then(Value::as_f64).unwrap_or(0.0) > 1.0 {
            return Ok(ended("done", Some(format!("Several {record_kind} Records match {by_field} \"{value}\", so none was taken.")), Some("several"), search.clone(), found));
        }
        let mut record = found.get("records").and_then(Value::as_array).and_then(|r| r.first()).cloned();
        let mut how = "found";
        let mut unsaved = Vec::new();
        if record.is_none() {
            let Some(create) = step.get("create") else {
                return Ok(ended("skipped", Some(format!("No {record_kind} Record matches {by_field} \"{value}\".")), Some("not-found"), search.clone(), Value::Null));
            };
            let (made, left_out) = act_fitting(ctx, "records.create", json!({ "kind": record_kind, "fields": render_fields(create, values) }), Some(looked_up_by(step)), &format!("{step_id}.create"), None, None).await?;
            (record, unsaved) = (Some(made), left_out);
            how = "created";
        }
        let record = record.unwrap_or(Value::Null);
        if let Some(link) = step.get("link") {
            act(ctx, "records.links.add", json!({ "fromId": enrolled_id, "toId": record.get("id").cloned().unwrap_or(Value::Null), "labelId": link.get("labelId").cloned().unwrap_or(Value::Null) }), &format!("{step_id}.link"), None, None)
                .await?;
        }
        Ok(Done { partly: !unsaved.is_empty(), ..ended("done", joined(&unsaved), Some(how), search.clone(), record) })
    }
    .await;
    match attempt {
        Ok(done) => Ok(done),
        Err(error) => match Refused::of(&error) {
            Some(refused) => Ok(Done { setup: refused.setup, refused: true, ..ended("skipped", Some(refused.message), None, search, Value::Null) }),
            None => Err(error),
        },
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Done {
    pub visitor_data: bool,
    pub outcome: String,
    pub reason: Option<String>,
    pub without: Vec<String>,
    pub branch: Option<String>,
    pub input: Value,
    pub output: Value,
    pub message_id: Option<String>,
    pub printed: Option<Vec<String>>,
    pub next: Option<String>,
    pub waiting: Value,
    pub engine_branch: Option<String>,
    pub until: Option<String>,
    pub ended: Option<String>,
    pub stops: Option<bool>,
    pub replaces: Option<i64>,
    pub trim_to: Option<i64>,
    pub setup: bool,
    pub refused: bool,
    pub partly: bool,
    pub calls: Option<Vec<(String, Value)>>,
}

pub fn plain(next: Option<&str>, outcome: &str, reason: Option<String>) -> Done {
    Done { outcome: outcome.to_owned(), reason, next: next.map(str::to_owned), ..Done::default() }
}

pub async fn ask_person(ctx: &Ctx, row: &EnrollmentRow, step: &Value, kind: &str, reason: &str) -> Result<(), Error> {
    let units: Vec<u16> = reason.encode_utf16().take(500).collect();
    let reason = String::from_utf16_lossy(&units);
    let result = ctx.tools().call(STEP_APPROVAL_TOOL, json!({ "enrollmentId": row.id, "stepId": step.get("id").cloned().unwrap_or(Value::Null), "kind": kind, "reason": reason })).await?;
    match result {
        CallResult::Ok { .. } => Ok(()),
        CallResult::Err(error) => Err(Error::Tool(error)),
    }
}

static LOCAL_TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d{4}-\d{2}-\d{2})[T ](\d{2}):(\d{2})(?::(\d{2})(?:\.\d+)?)?$").expect("local time"));
static US_TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(\d{1,2})/(\d{1,2})/(\d{4})[T ](\d{1,2}):(\d{2})(?::(\d{2}))?(?:\s*([ap])\.?m\.?)?$").expect("us time"));
static ZONED_TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(\d{4}-\d{2}-\d{2})T\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?(?:Z|[+-]\d{2}:\d{2})$").expect("zoned time"));
static DATE_ALONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:\d{4}-\d{2}-\d{2}|\d{1,2}/\d{1,2}/\d{4})$").expect("date alone"));

pub const GIVEN_TIME_FORMS: &str = "a date and time on the Calendar's clock (2026-12-01 14:00, or 12/01/2026 2:00 PM) or an instant with its zone (2026-12-01T14:00:00Z)";

fn pad(n: f64) -> String {
    let text = madops_base::json::js_number(n);
    if text.chars().count() < 2 { format!("0{text}") } else { text }
}

#[derive(Clone, Debug, PartialEq)]
pub enum BookingStart {
    Start(String),
    Local { date: String, time: String },
    Problem(String),
}

fn local_start(said: &str, date: &str, hour: f64, minute: &str, second: Option<&str>) -> BookingStart {
    let time = if hour.fract() == 0.0 && hour.is_finite() && hour >= 0.0 { format!("{}:{minute}", pad(hour)) } else { String::new() };
    let full = match second {
        None => time.clone(),
        Some(second) => format!("{time}:{second}"),
    };
    if !is_local_date(date) || !is_local_time(&full) {
        return BookingStart::Problem(format!("(\"{said}\") is not a real date or time"));
    }
    BookingStart::Local { date: date.to_owned(), time }
}

fn js_number(text: &str) -> f64 {
    madops_base::z::string_to_number(text)
}

pub fn booking_start(text: &str) -> BookingStart {
    let said = js_trim(text).to_owned();
    if said.is_empty() {
        return BookingStart::Problem("is empty".to_owned());
    }
    if let Some(local) = LOCAL_TIME.captures(&said) {
        let group = |n: usize| local.get(n).map(|m| m.as_str());
        return local_start(&said, group(1).unwrap_or(""), js_number(group(2).unwrap_or("")), group(3).unwrap_or(""), group(4));
    }
    if let Some(us) = US_TIME.captures(&said) {
        let group = |n: usize| us.get(n).map(|m| m.as_str());
        let mut hour = js_number(group(4).unwrap_or(""));
        if let Some(half) = group(7) {
            hour = if !(1.0..=12.0).contains(&hour) { f64::NAN } else { (hour % 12.0) + if half.to_lowercase() == "p" { 12.0 } else { 0.0 } };
        }
        let date = format!("{}-{}-{}", group(3).unwrap_or(""), pad(js_number(group(1).unwrap_or(""))), pad(js_number(group(2).unwrap_or(""))));
        return local_start(&said, &date, hour, group(5).unwrap_or(""), group(6));
    }
    let at = ZONED_TIME.captures(&said).and_then(|z| z.get(1).map(|m| m.as_str().to_owned())).filter(|d| is_local_date(d)).and_then(|_| date_parse(&said));
    if let Some(at) = at {
        return BookingStart::Start(iso_ms(at));
    }
    if DATE_ALONE.is_match(&said) {
        return BookingStart::Problem(format!("(\"{said}\") is a date with no time"));
    }
    BookingStart::Problem(format!("(\"{said}\") is not {GIVEN_TIME_FORMS}"))
}

pub const TRIGGER_BOOKING_NONE: &str = "This Enrollment did not start from an appointment, so there is no appointment to update.";
pub const TRIGGER_BOOKING_NO_CONTACT: &str = "An appointment's status is set for a Contact, and this run has none.";

pub async fn trigger_booking(ctx: &Ctx, record_kind: Option<&str>, record_id: Option<&str>, named: Option<&Value>, none: &str, no_contact: &str) -> Result<String, Error> {
    let named = match named {
        Some(Value::String(named)) if !named.is_empty() => named.clone(),
        _ => return Err(refuse(none, false)),
    };
    let Some(record_id) = record_id.filter(|_| record_kind == Some("contact")) else { return Err(refuse(no_contact, false)) };
    let mut contact_id: Option<Value> = None;
    match ctx.tools().call("calendars.bookings.get", json!({ "id": named })).await.and_then(data_of) {
        Ok(data) => contact_id = data.get("contactId").cloned(),
        Err(error) => match Refused::of(&error) {
            None => return Err(error),
            Some(refused) if refused.code == "forbidden" => {
                return Err(refuse("The workflow may no longer read appointments, so the appointment the trigger names was left alone.", true));
            }
            Some(_) => {}
        },
    }
    if contact_id.as_ref().and_then(Value::as_str) != Some(record_id) {
        return Err(refuse("The appointment the trigger names is not the enrolled Contact's in this Sub-account, so it was left alone.", false));
    }
    Ok(named)
}

pub fn opportunity_call(step: &Value, contact_id: Option<&str>, record: &Obj, values: StepValues, several: bool) -> (String, Value) {
    let known = contact_display_name(&Value::Object(record.clone()));
    let contact_name = if known.is_empty() { "Opportunity".to_owned() } else { known };
    let named = match step.get("opportunityName").and_then(Value::as_str) {
        None => String::new(),
        Some(name) => js_trim(&render(name, values, false)).to_owned(),
    };
    let source = match step.get("source").and_then(Value::as_str) {
        None => String::new(),
        Some(source) => js_trim(&render(source, values, false)).to_owned(),
    };
    let mut fields = Map::new();
    fields.insert("pipelineId".into(), step.get("pipelineId").cloned().unwrap_or(Value::Null));
    for key in ["stageId", "value", "ownerId"] {
        if let Some(v) = step.get(key) {
            fields.insert(key.into(), v.clone());
        }
    }
    if !source.is_empty() {
        fields.insert("source".into(), Value::String(source));
    }
    fields.insert("contactId".into(), json!(contact_id));
    if several {
        let mut input = Map::new();
        input.insert("name".into(), Value::String(if named.is_empty() { contact_name } else { named }));
        input.extend(fields);
        input.insert("severalOpen".into(), Value::Bool(true));
        return ("opportunities.create".to_owned(), Value::Object(input));
    }
    let mut input = Map::new();
    if named.is_empty() {
        input.insert("nameIfNew".into(), Value::String(contact_name));
    } else {
        input.insert("name".into(), Value::String(named));
    }
    input.extend(fields);
    ("opportunities.upsert".to_owned(), Value::Object(input))
}

fn as_words(asked: &Schema, raw: &Value, filled: &mut Value, values: StepValues) {
    match (raw, filled) {
        (Value::String(source), filled @ (Value::Number(_) | Value::Bool(_))) if asked.parse(filled).is_err() => {
            let said = Value::String(render(source, values, false));
            if asked.parse(&said).is_ok() {
                *filled = said;
            }
        }
        (Value::Object(raw), Value::Object(filled)) => {
            let asked = inside(asked);
            for (key, value) in filled {
                if let (Some(asked), Some(raw)) = (asked.field(key), raw.get(key)) {
                    as_words(asked, raw, value, values);
                }
            }
        }
        (Value::Array(raw), Value::Array(filled)) => {
            let asked = inside(asked);
            for (raw, value) in raw.iter().zip(filled) {
                as_words(asked, raw, value, values);
            }
        }
        _ => {}
    }
}

fn inside(schema: &Schema) -> &Schema {
    schema.unwrap().map_or(schema, inside)
}

fn holds_nothing(value: &Value) -> bool {
    value.is_null() || *value == json!([]) || value.as_str().is_some_and(|text| js_trim(text).is_empty())
}

const HOLDS_BACK: [(&str, &str, &str); 17] = [
    ("payments.refunds.create", "amount", ""),
    ("payments.refunds.create", "items", "amount"),
    ("payments.invoices.pay", "amount", ""),
    ("payments.invoices.schedules.create", "count", "endsOn"),
    ("payments.invoices.schedules.create", "endsOn", "count"),
    ("payments.subscriptions.create", "startsOn", ""),
    ("affiliate-payouts.record", "amount", ""),
    ("affiliate-payouts.create", "affiliateIds", ""),
    ("calendars.bookings.cancel", "keepSeats", ""),
    ("memberships.events.cancel", "occurrence", ""),
    ("social.posts.publish", "accountIds", ""),
    ("sites.trash.empty", "ids", ""),
    ("email-campaigns.schedule", "at", ""),
    ("email-campaigns.resend", "at", ""),
    ("records.bulk.start", "startAt", ""),
    ("opportunities.bulk.start", "startAt", ""),
    ("ad-rules.create", "targetIds", ""),
];

const POSTS: [&str; 2] = [SLACK_POST, "discord.messages.post"];

pub fn tool_input_of(tool: Option<&Tool>, raw: &Obj, rendered: Value, values: StepValues) -> Result<Value, Error> {
    let (Some(tool), Value::Object(rendered_map)) = (tool, &rendered) else { return Ok(rendered) };
    let mut out = rendered_map.clone();
    for (key, value) in rendered_map {
        let Some(field) = tool.input.field(key) else { continue };
        if let (Some(raw), Some(filled)) = (raw.get(key), out.get_mut(key)) {
            as_words(field, raw, filled, values);
        }
        if merge_fields(raw.get(key).unwrap_or(&Value::Null)).is_empty() {
            continue;
        }
        if holds_nothing(value) && HOLDS_BACK.iter().any(|(name, held, or)| *name == tool.name && held == key && rendered_map.get(*or).is_none_or(holds_nothing)) {
            return Err(refuse(format!("The step's {key} had no value in this run, so the step did not run."), false));
        }
        let left_out = if value.is_null() { POSTS.contains(&tool.name) } else { value.is_string() && holds_nothing(value) };
        if left_out && field.parse(value).is_err() && field.parse_opt(None).is_ok() {
            out.remove(key);
        }
    }
    Ok(Value::Object(out))
}

pub fn opportunity_id_of(out: &Value) -> String {
    if let Some(Value::String(id)) = out.get("opportunity").and_then(|o| o.get("id")) {
        return id.clone();
    }
    out.get("id").and_then(Value::as_str).unwrap_or("").to_owned()
}

pub async fn first_stage_of(ctx: &Ctx, step: &Value, several: bool) -> Result<Value, Error> {
    if !several || step.get("stageId").is_some() {
        return Ok(step.clone());
    }
    let read = data_of(ctx.tools().call("pipelines.get", json!({ "id": step.get("pipelineId").cloned().unwrap_or(Value::Null) })).await?)?;
    match read.get("stages").and_then(Value::as_array).and_then(|s| s.first()).and_then(|s| s.get("id")) {
        Some(Value::String(first)) => {
            let mut out = step.clone();
            out["stageId"] = Value::String(first.clone());
            Ok(out)
        }
        _ => Ok(step.clone()),
    }
}
