// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::context::{CallResult, Ctx, NestedCallOptions};
use madops_base::error::{Error, ErrorCode, fields_in_words};
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::shared::wall_clock::{is_local_date, is_local_time};
use madops_base::tool::{SensitiveKind, Tool};
use madops_base::z::js_trim;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::definition::{StepValues, merge_fields, render, render_deep};
use madops_base::record::merge::MergeSpot;
use crate::enrollments::EnrollmentRow;
use crate::js::Obj;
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

pub struct WalletRefused;

impl WalletRefused {
    pub fn error(message: &str) -> Error {
        Error::other(format!("{WALLET_MARK}{message}"))
    }

    pub fn of(error: &Error) -> Option<String> {
        let Error::Other(text) = error else { return None };
        text.strip_prefix(WALLET_MARK).map(str::to_owned)
    }
}

pub fn data_of(result: CallResult) -> Result<Value, Error> {
    let error = match result {
        CallResult::Ok { data, .. } => return Ok(data),
        CallResult::Err(error) => error,
    };
    if error.code == ErrorCode::QuotaExceeded {
        return Err(WalletRefused::error(&error.message));
    }
    if LOGGED_AND_ON.contains(&error.code) && error.waits_for.is_none() {
        let own: Vec<_> = error.fields.clone().unwrap_or_default().into_iter().filter(|f| f.message != error.message).collect();
        let fields = if own.is_empty() { None } else { fields_in_words(&error.message, &own) };
        let message = match fields {
            None => error.message.clone(),
            Some(fields) => format!("{} {}", error.message, fields),
        };
        return Err(Refused { message, setup: error.setup == Some(true), code: error.code.as_str().to_owned() }.into_error());
    }
    Err(error.into())
}

pub const WALLET_RETRY_MS: i64 = 10 * 60_000;

pub fn wallet_wait(step_id: &str, reason: &str, now: i64) -> Done {
    let until = iso_ms(now + WALLET_RETRY_MS);
    Done {
        waiting: json!({ "kind": "problem", "until": until, "reason": reason, "requestId": null }),
        until: Some(until),
        engine_branch: Some(HELD.wait.to_owned()),
        ..plain(Some(step_id), "waiting", Some(reason.to_owned()))
    }
}

pub async fn act(ctx: &Ctx, name: &str, input: Value, key: &str, sensitive: Option<(SensitiveKind, String)>, visitor_field_keys: Option<&[String]>) -> Result<Value, Error> {
    let options = NestedCallOptions {
        key: Some(key.to_owned()),
        as_own_action: true,
        sensitive,
        visitor_field_keys: visitor_field_keys.filter(|k| !k.is_empty()).map(<[String]>::to_vec),
        ..NestedCallOptions::default()
    };
    let result = ctx.tools().call_with(name, input, options).await?;
    data_of(result)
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

pub fn find_create_search(step: &Value, values: StepValues) -> (String, Value) {
    let by = step.get("by").cloned().unwrap_or(Value::Null);
    let field = by.get("field").and_then(Value::as_str).unwrap_or("").to_owned();
    let value = js_trim(&render(by.get("value").and_then(Value::as_str).unwrap_or(""), values, true)).to_owned();
    let mut equals = Map::new();
    equals.insert(field, Value::String(value.clone()));
    (value, json!({ "kind": step.get("recordKind").cloned().unwrap_or(Value::Null), "equals": equals, "limit": 2 }))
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
    let (value, search) = find_create_search(step, values);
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
        if record.is_none() {
            let Some(create) = step.get("create") else {
                return Ok(ended("skipped", Some(format!("No {record_kind} Record matches {by_field} \"{value}\".")), Some("not-found"), search.clone(), Value::Null));
            };
            record = Some(act(ctx, "records.create", json!({ "kind": record_kind, "fields": render_deep(create, values) }), &format!("{step_id}.create"), None, None).await?);
            how = "created";
        }
        let record = record.unwrap_or(Value::Null);
        if let Some(link) = step.get("link") {
            act(ctx, "records.links.add", json!({ "fromId": enrolled_id, "toId": record.get("id").cloned().unwrap_or(Value::Null), "labelId": link.get("labelId").cloned().unwrap_or(Value::Null) }), &format!("{step_id}.link"), None, None)
                .await?;
        }
        Ok(ended("done", None, Some(how), search.clone(), record))
    }
    .await;
    match attempt {
        Ok(done) => Ok(done),
        Err(error) => match Refused::of(&error) {
            Some(refused) => Ok(Done { setup: refused.setup, ..ended("skipped", Some(refused.message), None, search, Value::Null) }),
            None => Err(error),
        },
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Done {
    pub visitor_data: bool,
    pub outcome: String,
    pub reason: Option<String>,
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

pub enum Booking {
    Id(String),
    Skip(String),
}

pub const TRIGGER_BOOKING_NONE: &str = "This Enrollment did not start from an appointment, so there is no appointment to update.";
pub const TRIGGER_BOOKING_NO_CONTACT: &str = "An appointment's status is set for a Contact, and this run has none.";

pub async fn trigger_booking(ctx: &Ctx, record_kind: Option<&str>, record_id: Option<&str>, named: Option<&Value>, none: &str, no_contact: &str) -> Result<Booking, Error> {
    let named = match named {
        Some(Value::String(named)) if !named.is_empty() => named.clone(),
        _ => return Ok(Booking::Skip(none.to_owned())),
    };
    let Some(record_id) = record_id.filter(|_| record_kind == Some("contact")) else { return Ok(Booking::Skip(no_contact.to_owned())) };
    let mut contact_id: Option<Value> = None;
    match ctx.tools().call("calendars.bookings.get", json!({ "id": named })).await.and_then(data_of) {
        Ok(data) => contact_id = data.get("contactId").cloned(),
        Err(error) => match Refused::of(&error) {
            None => return Err(error),
            Some(refused) if refused.code == "forbidden" => {
                return Ok(Booking::Skip("The workflow may no longer read appointments, so the appointment the trigger names was left alone.".to_owned()));
            }
            Some(_) => {}
        },
    }
    if contact_id.as_ref().and_then(Value::as_str) != Some(record_id) {
        return Ok(Booking::Skip("The appointment the trigger names is not the enrolled Contact's in this Sub-account, so it was left alone.".to_owned()));
    }
    Ok(Booking::Id(named))
}

pub fn opportunity_call(step: &Value, contact_id: Option<&str>, record: &Obj, values: StepValues, several: bool) -> (String, Value) {
    let names: Vec<String> = ["firstName", "lastName"].iter().filter_map(|k| record.get(*k).and_then(Value::as_str)).filter(|v| !v.is_empty()).map(str::to_owned).collect();
    let joined = names.join(" ");
    let contact_name = if joined.is_empty() { "Opportunity".to_owned() } else { joined };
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

pub fn tool_input_of(tool: Option<&Tool>, raw: &Obj, rendered: Value) -> Value {
    let (Some(tool), Value::Object(rendered_map)) = (tool, &rendered) else { return rendered };
    let mut out = rendered_map.clone();
    for (key, value) in rendered_map {
        let Some(field) = tool.input.field(key) else { continue };
        let Value::String(text) = value else { continue };
        if !js_trim(text).is_empty() || merge_fields(raw.get(key).unwrap_or(&Value::Null)).is_empty() {
            continue;
        }
        if field.parse(value).is_err() && field.parse_opt(None).is_ok() {
            out.remove(key);
        }
    }
    Value::Object(out)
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
