// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock, Mutex};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::Datelike;
use madops_base::context::{CallResult, Ctx, OutsideOptions};
use madops_base::db::{Param, database_now};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError, fields_in_words};
use madops_base::front::start::whatwg_url;
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::secrets;
use madops_base::record::Place;
use madops_base::record::access::user_in_sub_account;
use madops_base::record::fields::{LoadFields, check_value, hidden_keys, load_fields};
use madops_base::record::filter::{FilterEnvOptions, QueryOptions, Reader, filter_env, query_records};
use madops_base::record::merge::MergeSpot;
use madops_base::secrets::PutSecret;
use madops_base::seams::code_runtime::{FetchAnswer, FetchRequest, Reach, reach_out};
use madops_base::shared::local_time::{LocalUnit, add_days, date_of, instant_at, is_local_date, is_time_zone, next_first_date, offset_at, weekday_of};
use madops_base::shared::phone::contact_zone;
use madops_base::url::form_urlencoded;
use madops_base::z::{self, number_string};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::approvals::{APPROVAL_COLUMNS, ApprovalRow, log_approval};
use crate::catalogue::POST_APPROVAL_TOOL;
use crate::definition::{conditions, merge_fields, render, render_deep};
use crate::enrollments::{EnrollmentRow, StepRuns, enrollments_here};
use crate::js::{Obj, text as as_text};
use crate::program::{HELD, LONGEST_WAIT_MS, Pinned, SEND_BRANCH, waits_for_send};
use crate::store::db_of;
use crate::timed::timed_now;
use crate::tools::acting::{Done, Refused, act, ask_person, data_of, plain};
use crate::tools::common::{catalogue, network};
use crate::tools::windows::{in_words, window_shut};

pub type Values = Arc<dyn Fn(&str, Option<&MergeSpot>) -> Option<Value> + Send + Sync>;
pub type Untrusted = Arc<dyn Fn(&str) -> bool + Send + Sync>;

pub struct StepRun {
    pub ctx: Ctx,
    pub row: EnrollmentRow,
    pub pinned: Arc<Pinned>,
    pub record: Obj,
    pub values: Values,
    pub untrusted: Untrusted,
    pub facts: Obj,
    pub log: Arc<[Value]>,
    pub check: bool,
    pub held: Option<StepRuns>,
}

fn s<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn n(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(Value::as_f64)
}

fn id_of(step: &Value) -> &str {
    s(step, "id").unwrap_or("")
}

fn num(x: f64) -> String {
    number_string(x)
}

pub fn waiting_at(log: &[Value], step_id: &str) -> Option<usize> {
    log.iter().rposition(|entry| entry.get("stepId").and_then(Value::as_str) == Some(step_id) && entry.get("outcome").and_then(Value::as_str) == Some("waiting"))
}

fn kept(run: &StepRun, step_id: &str) -> Obj {
    waiting_at(&run.log, step_id).and_then(|at| run.log.get(at)).and_then(|entry| entry.get("output")).and_then(Value::as_object).cloned().unwrap_or_default()
}

fn iso(ms: i64) -> String {
    iso_ms(ms)
}

fn branch_of(branches: Option<&Value>, names: &[&str], at: usize) -> Option<Value> {
    let list = branches.and_then(Value::as_array)?;
    let wanted: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
    list.iter()
        .find(|b| wanted.contains(&s(b, "id").unwrap_or("").to_lowercase()) || wanted.contains(&s(b, "name").unwrap_or("").to_lowercase()))
        .or_else(|| list.get(at))
        .cloned()
}

fn wait_until(run: &StepRun, step: &Value, until: i64, waiting: Option<Value>, output: Obj, reason: &str) -> Done {
    let now = timed_now();
    let at = until.min(now + LONGEST_WAIT_MS);
    let replaces = if run.check { waiting_at(&run.log, id_of(step)) } else { None };
    let mut shown = output;
    shown.insert("until".into(), json!(iso(until)));
    let next = if waiting.is_none() { Some(id_of(step)) } else { s(step, "next") };
    let waiting = match waiting {
        None => Value::Null,
        Some(Value::Object(mut w)) => {
            w.insert("until".into(), if until >= now + LONGEST_WAIT_MS { Value::Null } else { json!(iso(until)) });
            Value::Object(w)
        }
        Some(other) => other,
    };
    Done {
        output: Value::Object(shown),
        waiting,
        engine_branch: Some(HELD.wait.to_owned()),
        until: Some(iso(at)),
        replaces: replaces.map(|r| r as i64),
        ..plain(next, "waiting", Some(reason.to_owned()))
    }
}

fn go_on(run: &StepRun, step: &Value, outcome: &str, reason: Option<String>, branch: Option<&Value>, input: Option<Value>, output: Option<Value>) -> Done {
    let replaces = if run.check { waiting_at(&run.log, id_of(step)) } else { None };
    let next = match branch {
        Some(b) => s(b, "next"),
        None => s(step, "next"),
    };
    let mut done = plain(next, if branch.is_some() { "branched" } else { outcome }, reason);
    if let Some(input) = input {
        done.input = input;
    }
    if let Some(output) = output {
        done.output = output;
    }
    match branch {
        Some(b) => done.branch = s(b, "id").map(str::to_owned),
        None => done.engine_branch = Some(HELD.on.to_owned()),
    }
    if outcome == "skipped" {
        done.outcome = "skipped".to_owned();
    }
    if let Some(at) = replaces {
        done.replaces = Some(at as i64);
    }
    done
}

fn waiting_on(kind: &str, reason: &str, request_id: Option<&str>) -> Value {
    json!({ "kind": kind, "reason": reason, "requestId": request_id })
}


pub fn holds_on(value: Option<&Value>, op: &str, want: Option<&Value>) -> bool {
    let list: Option<Vec<String>> = match value {
        Some(Value::Array(items)) => Some(
            items
                .iter()
                .map(|v| match v {
                    Value::Object(o) if o.contains_key("name") => as_text(o.get("name")),
                    other => as_text(Some(other)),
                })
                .collect(),
        ),
        _ => None,
    };
    let text_of = match &list {
        Some(list) => list.join(","),
        None => as_text(value),
    };
    let w = as_text(want).to_lowercase();
    let has = |w: &str| match &list {
        Some(list) => list.iter().any(|v| v.to_lowercase() == w),
        None => text_of.to_lowercase() == w,
    };
    let micros = match value {
        Some(Value::Object(o)) => o.get("amountMicros").and_then(Value::as_f64),
        _ => None,
    };
    let n = micros.unwrap_or_else(|| crate::js::number(value));
    let m = crate::js::number(want);
    match op {
        "is" => match micros {
            None => has(&w),
            Some(micros) => !w.is_empty() && micros == m,
        },
        "is_not" => match micros {
            None => !has(&w),
            Some(micros) => w.is_empty() || micros != m,
        },
        "contains" => text_of.to_lowercase().contains(&w),
        "starts_with" => text_of.to_lowercase().starts_with(&w),
        "empty" | "is_empty" => text_of.is_empty(),
        "not_empty" => !text_of.is_empty(),
        "more_than" => !text_of.is_empty() && n.is_finite() && m.is_finite() && n > m,
        "less_than" => !text_of.is_empty() && n.is_finite() && m.is_finite() && n < m,
        "before" => matches!((date_parse(&text_of), date_parse(&as_text(want))), (Some(a), Some(b)) if a < b),
        "after" => matches!((date_parse(&text_of), date_parse(&as_text(want))), (Some(a), Some(b)) if a > b),
        _ => false,
    }
}

fn condition_holds<'a>(run: &'a StepRun, condition: Option<&'a Value>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, Error>> + Send + 'a>> {
    Box::pin(async move {
        let Some(node) = condition.filter(|c| !c.is_null()) else { return Ok(true) };
        if let Some(all) = node.get("all").and_then(Value::as_array) {
            for part in all {
                if !condition_holds(run, Some(part)).await? {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
        if let Some(any) = node.get("any").and_then(Value::as_array) {
            for part in any {
                if condition_holds(run, Some(part)).await? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        let Some(leaf) = conditions(node).into_iter().next() else { return Ok(false) };
        if leaf.field.starts_with("trigger.") || leaf.field.starts_with("steps.") {
            return Ok(holds_on((run.values)(&leaf.field, None).as_ref(), &leaf.op, leaf.value.as_ref()));
        }
        let row = &run.row;
        let (Some(record_id), Some(record_kind)) = (&row.record_id, &row.record_kind) else { return Ok(false) };
        let db = db_of(&run.ctx)?;
        let place = Place { sub_account_id: row.sub_account_id.clone(), account_id: row.account_id.clone() };
        let env = filter_env(db, &place, record_kind, Reader::Context(&run.ctx), FilterEnvOptions::default()).await?;
        let field = leaf.field.strip_prefix("fields.").unwrap_or(&leaf.field).to_owned();
        if env.hidden.contains(&field) {
            return Err(Error::Tool(ToolError::new(
                ErrorCode::Forbidden,
                format!("The publisher's Role hides the field \"{field}\", so this step cannot read it to choose a branch. Someone whose Role sees it must publish the workflow again."),
            )));
        }
        let mut filter = Map::new();
        filter.insert("field".into(), json!(field));
        filter.insert("op".into(), json!(leaf.op));
        if let Some(value) = &leaf.value {
            filter.insert("value".into(), value.clone());
        }
        let filter = Value::Object(filter);
        let options = QueryOptions { filter: Some(&filter), ids: Some(vec![record_id.clone()]), limit: Some(1), ..QueryOptions::default() };
        match query_records(db, &env, &run.ctx.visibility, &options).await {
            Ok(found) => Ok(found.broken.is_empty() && found.ids.contains(record_id)),
            Err(Error::Tool(error)) if error.code == ErrorCode::InvalidInput => Ok(false),
            Err(error) => Err(error),
        }
    })
}

fn branches_of(step: &Value) -> Vec<Value> {
    step.get("branches").and_then(Value::as_array).cloned().unwrap_or_default()
}

pub async fn if_else(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let branches = branches_of(step);
    let mut taken: Option<&Value> = None;
    for branch in &branches {
        if condition_holds(run, branch.get("condition")).await? {
            taken = Some(branch);
            break;
        }
    }
    let taken = taken.or(branches.last());
    Ok(go_on(run, step, "branched", None, taken, None, None))
}

pub fn split(run: &StepRun, step: &Value) -> Done {
    let branches = branches_of(step);
    let percent = |b: &Value| n(b, "percent").unwrap_or(0.0);
    let total: f64 = branches.iter().map(percent).sum();
    let mut roll = rand::random::<f64>() * if total == 0.0 || total.is_nan() { 1.0 } else { total };
    let mut taken = branches.last();
    for branch in &branches {
        roll -= percent(branch);
        if roll < 0.0 && percent(branch) > 0.0 {
            taken = Some(branch);
            break;
        }
    }
    go_on(run, step, "branched", None, taken, None, None)
}

pub fn router(run: &StepRun, step: &Value) -> Done {
    let value = render(s(step, "value").unwrap_or(""), &*run.values, true).to_lowercase();
    let branches = branches_of(step);
    let taken = branches
        .iter()
        .find(|b| crate::js::strings(b.get("values")).iter().any(|v| v.to_lowercase() == value))
        .or_else(|| branches.iter().find(|b| b.get("values").is_none()));
    let Some(taken) = taken else {
        return Done { stops: Some(true), ..plain(None, "skipped", Some(format!("No branch takes the value \"{value}\"."))) };
    };
    go_on(run, step, "branched", None, Some(taken), Some(json!({ "value": value })), None)
}

const CONTACT_FIELDS: [&str; 11] = ["firstName", "lastName", "email", "phone", "type", "city", "companyName", "dateOfBirth", "address", "timeZone", "source"];

fn empty(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null)) || value.and_then(Value::as_str) == Some("")
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

static DATE_TOKENS: LazyLock<Regex> = LazyLock::new(|| Regex::new("YYYY|MMMM|MMM|MM|DD|D").expect("date tokens"));

fn to_fixed(x: f64, digits: f64) -> Result<String, String> {
    let f = if digits.is_nan() { 0.0 } else { digits.trunc() };
    if !(0.0..=100.0).contains(&f) {
        return Err("toFixed() digits argument must be between 0 and 100".to_owned());
    }
    if !x.is_finite() || x.abs() >= 1e21 {
        return Ok(number_string(x));
    }
    let places = f as usize;
    let exact = format!("{:.1100}", x.abs());
    let (whole, frac) = exact.split_once('.').unwrap_or((&exact, ""));
    let mut digits: Vec<u8> = format!("{whole}{}", &frac[..places.min(frac.len())]).into_bytes();
    if frac.as_bytes().get(places).is_some_and(|d| *d >= b'5') {
        let mut at = digits.len();
        loop {
            if at == 0 {
                digits.insert(0, b'1');
                break;
            }
            at -= 1;
            if digits[at] == b'9' {
                digits[at] = b'0';
            } else {
                digits[at] += 1;
                break;
            }
        }
    }
    let mut out = String::from_utf8(digits).unwrap_or_default();
    if places > 0 {
        let cut = out.len() - places;
        out.insert(cut, '.');
    }
    Ok(if x < 0.0 { format!("-{out}") } else { out })
}

fn js_number(value: Option<&Value>) -> f64 {
    crate::js::number(value)
}

fn js_string(value: Option<&Value>) -> String {
    crate::js::string(value)
}

fn js_split(text: &str, separator: &str) -> Vec<String> {
    if separator.is_empty() {
        return text.encode_utf16().map(|u| String::from_utf16_lossy(&[u])).collect();
    }
    text.split(separator).map(str::to_owned).collect()
}

pub fn format(op: &str, inputs: &[Value], options: &Obj) -> Result<Value, String> {
    let first = inputs.first();
    let separator = |fallback: &str| options.get("separator").and_then(Value::as_str).unwrap_or(fallback).to_owned();
    match op {
        "date.format" => {
            let shown = js_string(first);
            let Some(ms) = date_parse(&shown) else { return Err(format!("\"{shown}\" is not a date.")) };
            let Some(date) = chrono::DateTime::from_timestamp_millis(ms) else { return Err(format!("\"{shown}\" is not a date.")) };
            let pattern = options.get("format").and_then(Value::as_str).unwrap_or("YYYY-MM-DD");
            let month = MONTHS.get(date.month0() as usize).copied().unwrap_or("");
            let out = DATE_TOKENS.replace_all(pattern, |caps: &regex::Captures| match &caps[0] {
                "YYYY" => date.year().to_string(),
                "MMMM" => month.to_owned(),
                "MMM" => month.chars().take(3).collect(),
                "MM" => format!("{:02}", date.month()),
                "DD" => format!("{:02}", date.day()),
                "D" => date.day().to_string(),
                other => other.to_owned(),
            });
            Ok(json!(out))
        }
        "text.upper" => Ok(json!(as_text(first).to_uppercase())),
        "text.lower" => Ok(json!(as_text(first).to_lowercase())),
        "text.trim" => Ok(json!(madops_base::z::js_trim(&as_text(first)))),
        "text.split" => Ok(json!(js_split(&as_text(first), &separator(",")).iter().map(|s| madops_base::z::js_trim(s).to_owned()).collect::<Vec<_>>())),
        "number.round" => {
            let places = options.get("places").and_then(Value::as_f64).unwrap_or(0.0);
            let fixed = to_fixed(js_number(first), places)?;
            Ok(crate::js::num_value(madops_base::z::string_to_number(&fixed)))
        }
        "number.add" => Ok(crate::js::num_value(inputs.iter().fold(0.0, |sum, v| sum + js_number(Some(v))))),
        "number.subtract" => Ok(crate::js::num_value(inputs.iter().skip(1).fold(js_number(first), |left, v| left - js_number(Some(v))))),
        "number.multiply" => Ok(crate::js::num_value(inputs.iter().fold(1.0, |product, v| product * js_number(Some(v))))),
        "number.divide" => {
            if inputs.iter().skip(1).any(|v| js_number(Some(v)) == 0.0) {
                return Err("A number cannot be divided by zero; nothing was written.".to_owned());
            }
            Ok(crate::js::num_value(inputs.iter().skip(1).fold(js_number(first), |left, v| left / js_number(Some(v)))))
        }
        "list.join" => {
            let items: Vec<Value> = match first {
                Some(Value::Array(items)) => items.clone(),
                _ => inputs.to_vec(),
            };
            Ok(json!(items.iter().map(|v| js_string(Some(v))).collect::<Vec<_>>().join(&separator(", "))))
        }
        "list.count" => Ok(json!(match first {
            Some(Value::Array(items)) => items.len(),
            _ => inputs.len(),
        })),
        _ => Err(format!("There is no formatter \"{op}\".")),
    }
}

async fn overflow_reason(run: &StepRun, kind: &str, id: &str, key: &str) -> Result<String, Error> {
    let number = json!(f64::MAX);
    if kind == "contact" && CONTACT_FIELDS.contains(&key)
        && let Some(tool) = catalogue().iter().find(|t| t.name == "contacts.update")
        && let Err(issues) = tool.input.parse(&json!({ "id": id, (key): number }))
    {
        let fields: Vec<_> = issues.into_iter().map(|mut issue| {
            issue.given = z::Given::Number(f64::INFINITY);
            FieldProblem::new(issue.path_text(), z::plain_words(&issue).unwrap_or(issue.message))
        }).collect();
        let message = format!("The input for {} is not valid.", tool.name);
        return Ok(match fields_in_words(&message, &fields) {
            Some(detail) => format!("{message} {detail}"),
            None => message,
        });
    }
    let place = Place { account_id: run.row.account_id.clone(), sub_account_id: run.row.sub_account_id.clone() };
    let fields = load_fields(db_of(&run.ctx)?, &place, Some(kind), LoadFields::default()).await?;
    let Some(field) = fields.iter().find(|f| f.key == key).filter(|_| !hidden_keys(&fields, &run.ctx.visibility).contains(key)) else {
        return Ok(format!("There is no field \"{key}\"."));
    };
    Ok(match field.type_.as_str() {
        "number" => format!("{} is a number field: null is not a number.", field.name),
        "money" => format!("{} is a money field: null is not a number, so it is not an amount of money.", field.name),
        "single-choice" | "multiple-choice" => format!("{} is a {} field: null is not one of its options: {}.", field.name, field.type_.replace('-', " "), field.options.join(", ")),
        _ => check_value(field, &number, key).err().map_or_else(|| "null is not a number.".to_owned(), |error| error.message),
    })
}

pub async fn formatter(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let next = s(step, "next");
    let op = s(step, "op").unwrap_or("");
    let inputs: Vec<Value> = step.get("inputs").and_then(Value::as_array).map(|l| l.iter().map(|i| render_deep(i, &*run.values)).collect()).unwrap_or_default();
    let options = step.get("options").and_then(Value::as_object).cloned().unwrap_or_default();
    let shown = json!({ "inputs": inputs, "options": step.get("options").cloned().unwrap_or_else(|| json!({})) });
    if op.starts_with("number.")
        && let Some(bad) = inputs.iter().find(|v| !empty(Some(v)) && !js_number(Some(v)).is_finite())
    {
        return Ok(Done {
            input: shown,
            ..plain(next, "skipped", Some(format!("\"{}\" is not a number, so {op} cannot use it; nothing was written.", as_text(Some(bad)))))
        });
    }
    let value = if op.starts_with("date.") && empty(inputs.first()) {
        Value::Null
    } else {
        match format(op, &inputs, &options) {
            Ok(value) => value,
            Err(message) => return Ok(Done { input: shown, ..plain(next, "skipped", Some(message)) }),
        }
    };
    let overflow = op.starts_with("number.") && value.is_null();
    if let Some(write_to) = s(step, "writeTo")
        && let (Some(id), Some(kind)) = (&run.row.record_id, &run.row.record_kind)
        && (overflow || !empty(Some(&value)))
    {
        if overflow {
            return Ok(plain(next, "skipped", Some(overflow_reason(run, kind, id, write_to).await?)));
        }
        let step_id = id_of(step);
        if kind == "contact" {
            let plain_field = CONTACT_FIELDS.contains(&write_to);
            let input = if plain_field {
                let mut o = Map::new();
                o.insert("id".into(), json!(id));
                o.insert(write_to.to_owned(), value.clone());
                Value::Object(o)
            } else {
                let mut fields = Map::new();
                fields.insert(write_to.to_owned(), value.clone());
                json!({ "id": id, "fields": fields })
            };
            let key = if plain_field { write_to.to_owned() } else { format!("fields.{write_to}") };
            let untrusted = merge_fields(step.get("inputs").unwrap_or(&Value::Null)).iter().any(|name| (run.untrusted)(name));
            let keys = if untrusted { vec![key] } else { Vec::new() };
            act(&run.ctx, "contacts.update", input, step_id, None, Some(&keys)).await?;
        } else {
            let mut fields = Map::new();
            fields.insert(write_to.to_owned(), value.clone());
            act(&run.ctx, "records.update", json!({ "kind": kind, "id": id, "fields": fields }), step_id, None, None).await?;
        }
    }
    let out_key = s(step, "output").unwrap_or("").to_owned();
    let mut output = Map::new();
    output.insert(out_key, value);
    Ok(Done { input: shown, output: Value::Object(output), ..plain(next, "done", None) })
}

const MOST_ROUNDS: usize = 1_000;

pub fn loop_(run: &StepRun, step: &Value) -> Done {
    let next = s(step, "next");
    let times = n(step, "times");
    let raw = match times {
        Some(times) => {
            let count = times.min(MOST_ROUNDS as f64).max(0.0) as usize;
            Value::Array((1..=count).map(|n| json!(n)).collect())
        }
        None => render_deep(step.get("over").unwrap_or(&json!("")), &*run.values),
    };
    let items: Vec<Value> = match raw {
        Value::Array(items) => items,
        other if empty(Some(&other)) => Vec::new(),
        other => vec![other],
    };
    let count = times.unwrap_or(items.len() as f64);
    let step_id = id_of(step);
    let last = run.log.iter().rposition(|entry| s(entry, "stepId") == Some(step_id));
    let before = last.and_then(|at| run.log.get(at));
    let going = before.is_some_and(|b| {
        b.get("branch") == Some(&Value::Null)
            && s(b, "outcome") == Some("done")
            && b.get("output").and_then(|o| o.get("index")).is_some_and(Value::is_number)
            && b.get("output").and_then(|o| o.get("round")) == Some(&Value::Bool(true))
    });
    let index = if going { before.and_then(|b| b.get("output")).and_then(|o| n(o, "index")).unwrap_or(0.0) + 1.0 } else { 0.0 };
    let rounds = items.len().min(MOST_ROUNDS);
    if items.is_empty() {
        return Done {
            input: json!({ "over": step.get("over").cloned().unwrap_or(Value::Null), "items": 0 }),
            engine_branch: Some(HELD.on.to_owned()),
            ..plain(next, "skipped", Some("The list is empty, so the loop was skipped.".to_owned()))
        };
    }
    if index >= rounds as f64 {
        let reason = if count > MOST_ROUNDS as f64 {
            format!("The loop stopped after 1,000 rounds, the most one loop runs; {} of its {} items were not reached.", num(count - MOST_ROUNDS as f64), num(count))
        } else {
            format!("The loop went through all {} item{}.", items.len(), if items.len() == 1 { "" } else { "s" })
        };
        return Done {
            input: json!({ "items": crate::js::num_value(count) }),
            output: json!({ "rounds": rounds }),
            engine_branch: Some(HELD.on.to_owned()),
            ..plain(next, "done", Some(reason))
        };
    }
    let item = if index.fract() == 0.0 { items.get(index as usize).cloned().unwrap_or(Value::Null) } else { Value::Null };
    Done {
        output: json!({ "item": item, "index": crate::js::num_value(index), "round": true }),
        engine_branch: Some(HELD.body.to_owned()),
        next: s(step, "body").map(str::to_owned),
        trim_to: if going { last.map(|l| l as i64) } else { None },
        ..plain(next, "done", Some(format!("Round {} of {rounds}.", num(index + 1.0))))
    }
}

fn unit_ms(unit: &str) -> Option<f64> {
    match unit {
        "minutes" => Some(60_000.0),
        "hours" => Some(3_600_000.0),
        "days" => Some(86_400_000.0),
        _ => None,
    }
}

fn for_ms(unit: &str) -> Option<f64> {
    if unit == "seconds" { Some(1_000.0) } else { unit_ms(unit) }
}

const WEEKDAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

fn fact_start(facts: &Obj) -> Option<i64> {
    let start = [facts.get("startTime"), facts.get("start"), facts.get("startsAt")].into_iter().flatten().find(|v| !v.is_null());
    start.and_then(Value::as_str).and_then(date_parse)
}

enum AppointmentNow {
    Cancelled,
    Start(i64),
}

async fn appointment_now(run: &StepRun) -> Result<Option<AppointmentNow>, Error> {
    let id = run.facts.get("bookingId").and_then(Value::as_str).filter(|i| !i.is_empty());
    let date = run.facts.get("occurrenceDate").and_then(Value::as_str).filter(|d| !d.is_empty());
    let named = date.is_some();
    let (Some(id), Some("contact"), Some(record_id)) = (id, run.row.record_kind.as_deref(), run.row.record_id.as_deref()) else { return Ok(None) };
    let mut ask = Map::new();
    ask.insert("id".into(), json!(id));
    if let Some(date) = date {
        ask.insert("occurrenceDate".into(), json!(date));
    }
    let booking = match run.ctx.tools().call("calendars.bookings.get", Value::Object(ask)).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => {
            return Ok((error.code == ErrorCode::NotFound || (named && error.code == ErrorCode::InvalidInput)).then_some(AppointmentNow::Cancelled));
        }
    };
    if booking.get("contactId").and_then(Value::as_str) != Some(record_id) {
        return Ok(None);
    }
    if s(&booking, "status") == Some("cancelled") {
        return Ok(Some(AppointmentNow::Cancelled));
    }
    let mut start = s(&booking, "start").and_then(date_parse);
    if !named
        && booking.get("series").is_some_and(|series| !series.is_null())
        && let Some(occurrences) = booking.get("occurrences").and_then(Value::as_array)
    {
        let Some(from) = fact_start(&run.facts) else { return Ok(None) };
        let day = s(&booking, "timeZone").filter(|z| is_time_zone(z)).map(|z| date_of(from, z).into_string());
        let start_of = |o: &Value| s(o, "start").and_then(date_parse);
        let gone = |o: &Value| s(o, "state") == Some("cancelled") || s(o, "status") == Some("cancelled");
        let wanted_day = match &day {
            Some(d) => json!(d),
            None => Value::Null,
        };
        let own = occurrences.iter().find(|o| o.get("originalDate") == Some(&wanted_day)).or_else(|| occurrences.iter().find(|o| !gone(o) && start_of(o).is_some_and(|at| at >= from)));
        let Some(own) = own.filter(|o| !gone(o)) else { return Ok(Some(AppointmentNow::Cancelled)) };
        start = start_of(own);
    }
    Ok(start.map(AppointmentNow::Start))
}

const CANCELLED: &str = "appointment cancelled";

pub async fn late_send(run: &StepRun, step: &Value) -> Result<Option<Done>, Error> {
    let steps = crate::definition::steps_of(&run.pinned.definition);
    let tied_of = |id: Option<&str>| -> Option<Value> {
        let found = steps.iter().find(|s| id.is_some() && s.get("id").and_then(Value::as_str) == id)?;
        if found.get("kind").and_then(Value::as_str) != Some("wait") {
            return None;
        }
        found.get("until").and_then(|u| u.get("appointment")).cloned()
    };
    let Some(latest) = run.log.iter().rev().find(|entry| tied_of(s(entry, "stepId")).is_some()) else { return Ok(None) };
    let booking = appointment_now(run).await?;
    let next = s(step, "next");
    if matches!(booking, Some(AppointmentNow::Cancelled)) {
        return Ok(Some(Done {
            next: None,
            ended: Some(CANCELLED.to_owned()),
            ..plain(next, "skipped", Some("Not sent: the appointment was cancelled, so the Enrollment ended.".to_owned()))
        }));
    }
    let start = match booking {
        Some(AppointmentNow::Start(at)) => Some(at),
        _ => fact_start(&run.facts),
    };
    let offset = tied_of(s(latest, "stepId")).and_then(|a| n(&a, "offsetMinutes")).unwrap_or(0.0);
    if offset < 0.0
        && let Some(start) = start
        && start <= timed_now()
    {
        let zone = window_zone(&run.ctx, &run.record, &run.pinned).await?;
        return Ok(Some(plain(next, "skipped", Some(format!("Not sent: the appointment had already started ({}), so this reminder before it was skipped.", in_words(start, &zone))))));
    }
    Ok(None)
}

fn until_of(run: &StepRun, step: &Value, now: i64, zone: &str) -> Result<Option<i64>, String> {
    let empty_until = json!({});
    let until = step.get("until").unwrap_or(&empty_until);
    if let Some(at) = until.get("at") {
        return Ok(at.as_str().and_then(date_parse));
    }
    if let Some(field) = until.get("field") {
        let name = s(field, "name").unwrap_or("");
        let raw = (run.values)(&format!("record.{name}"), None).filter(|v| !v.is_null()).or_else(|| (run.values)(&format!("record.fields.{name}"), None));
        let day: String = as_text(raw.as_ref()).chars().take(10).collect();
        if !is_local_date(&day) {
            return Err(format!("The field {name} holds no date to wait for."));
        }
        let offset = n(field, "offsetDays").unwrap_or(0.0) as i64;
        return Ok(Some(instant_at(&add_days(&day, offset), s(until, "time").unwrap_or("09:00"), zone)));
    }
    if let Some(appointment) = until.get("appointment") {
        let Some(at) = fact_start(&run.facts) else { return Err("There is no appointment to wait for.".to_owned()) };
        return Ok(Some(at + (n(appointment, "offsetMinutes").unwrap_or(0.0) * 60_000.0) as i64));
    }
    let mut day = date_of(now, zone).into_string();
    for _ in 0..9 {
        let weekday_matches = match s(until, "weekday") {
            None => true,
            Some(weekday) => weekday_of(&day).and_then(|w| WEEKDAYS.get(w as usize)).copied() == Some(weekday),
        };
        if weekday_matches {
            let at = instant_at(&day, s(until, "time").unwrap_or("00:00"), zone);
            if at > now {
                return Ok(Some(at));
            }
        }
        day = add_days(&day, 1).into_string();
    }
    Err("The wait names no time to wait for.".to_owned())
}

fn event_words(kind: &str) -> &'static str {
    match kind {
        "reply" => "a reply",
        "email-open" => "the email to be opened",
        "task-completed" => "the Task to be completed",
        "appointment-booked" => "an appointment",
        "user-reply" => "a User's reply to the Contact",
        "link-click" => "a click on the link",
        _ => "undefined",
    }
}

pub async fn window_zone(ctx: &Ctx, record: &Obj, pinned: &Pinned) -> Result<String, Error> {
    let named = pinned.definition.get("settings").and_then(|s| s.get("timeZone")).and_then(Value::as_str).unwrap_or("");
    if named != "contact" && named != "sub-account" && is_time_zone(named) {
        return Ok(named.to_owned());
    }
    let own = if named == "sub-account" { None } else { contact_zone(record.get("timeZone").and_then(Value::as_str), record.get("phone").and_then(Value::as_str), ctx.now()) };
    if let Some(own) = own {
        return Ok(own);
    }
    let setting = ctx.tools().call("settings.get", json!({ "key": "general.time-zone" })).await?;
    let value = match setting {
        CallResult::Ok { data, .. } => data.get("value").and_then(Value::as_str).map(str::to_owned),
        CallResult::Err(_) => None,
    };
    Ok(value.filter(|v| is_time_zone(v)).unwrap_or_else(|| "UTC".to_owned()))
}

pub fn days_later(now: i64, days: i64, zone: &str) -> i64 {
    let wall = iso(now + offset_at(now, zone));
    instant_at(&add_days(&date_of(now, zone), days), wall.get(11..19).unwrap_or(""), zone)
}

fn opens_on(recurring: &Value, day: &str) -> bool {
    match s(recurring, "every") {
        Some("day") => true,
        Some("week") => {
            let today = weekday_of(day).and_then(|w| WEEKDAYS.get(w as usize)).copied();
            crate::js::strings(recurring.get("days")).iter().any(|d| Some(d.as_str()) == today)
        }
        _ => {
            let last_date = add_days(&next_first_date(day, LocalUnit::Month, 1), -1);
            let last = madops_base::z::string_to_number(last_date.get(8..10).unwrap_or(""));
            let today = madops_base::z::string_to_number(day.get(8..10).unwrap_or(""));
            today == n(recurring, "dayOfMonth").unwrap_or(1.0).min(last)
        }
    }
}

pub fn next_window(recurring: &Value, zone: &str, now: i64) -> Option<(i64, bool)> {
    let time = s(recurring, "time").unwrap_or("");
    let mut day = date_of(now, zone).into_string();
    for _ in 0..400 {
        if opens_on(recurring, &day) {
            let opens = instant_at(&day, time, zone);
            if opens > now {
                return Some((opens, false));
            }
            if let Some(closes) = s(recurring, "closes")
                && closes > time
                && now < instant_at(&day, closes, zone)
            {
                return Some((now, true));
            }
        }
        day = add_days(&day, 1).into_string();
    }
    None
}

fn day_name(d: &str) -> String {
    match d {
        "mon" => "Monday",
        "tue" => "Tuesday",
        "wed" => "Wednesday",
        "thu" => "Thursday",
        "fri" => "Friday",
        "sat" => "Saturday",
        "sun" => "Sunday",
        other => other,
    }
    .to_owned()
}

fn window_words(recurring: &Value) -> String {
    let days: Vec<String> = crate::js::strings(recurring.get("days")).iter().map(|d| day_name(d)).collect();
    let on = match s(recurring, "every") {
        Some("day") => "every day".to_owned(),
        Some("week") => {
            let named = if days.len() > 1 { format!("{} and {}", days[..days.len() - 1].join(", "), days.last().cloned().unwrap_or_default()) } else { days.first().cloned().unwrap_or_else(|| "week".to_owned()) };
            format!("every {named}")
        }
        _ => format!("on day {} of every month", num(n(recurring, "dayOfMonth").unwrap_or(1.0))),
    };
    let closes = s(recurring, "closes").map(|c| format!(" to {c}")).unwrap_or_default();
    format!("{on} at {}{closes}", s(recurring, "time").unwrap_or("undefined"))
}

fn advance_of(advance: &Value) -> Value {
    let mut out = Map::new();
    match advance.get("days") {
        None => {
            out.insert("every".into(), json!("day"));
        }
        Some(days) => {
            out.insert("every".into(), json!("week"));
            out.insert("days".into(), days.clone());
        }
    }
    out.insert("time".into(), advance.get("opens").cloned().unwrap_or(Value::Null));
    if let Some(closes) = advance.get("closes") {
        out.insert("closes".into(), closes.clone());
    }
    Value::Object(out)
}

fn within_words(within: &Value) -> String {
    let amount = n(within, "amount").unwrap_or(f64::NAN);
    let unit = s(within, "unit").unwrap_or("");
    let unit = if amount == 1.0 { unit.strip_suffix('s').unwrap_or(unit) } else { unit };
    format!("{} {unit}", num(amount))
}

async fn wait_for_conditions(run: &StepRun, step: &Value, conditions: &Value) -> Result<Done, Error> {
    let now = timed_now();
    let state = if run.check { kept(run, id_of(step)) } else { Obj::new() };
    let within = conditions.get("within");
    let until = match within {
        None => now + LONGEST_WAIT_MS + 60_000,
        Some(within) => match state.get("until").and_then(Value::as_str) {
            Some(until) => date_parse(until).unwrap_or(now),
            None => now + (n(within, "amount").unwrap_or(0.0) * unit_ms(s(within, "unit").unwrap_or("")).unwrap_or(f64::NAN)) as i64,
        },
    };
    let branches = step.get("branches");
    if condition_holds(run, conditions.get("filter")).await? {
        let reason = if run.check { "The Record now meets the conditions, so the Enrollment went on." } else { "The Record already met the conditions, so the Enrollment went on at once." };
        return Ok(go_on(run, step, "done", Some(reason.to_owned()), branch_of(branches, &["happened", "met", "yes"], 0).as_ref(), None, Some(json!({ "met": true }))));
    }
    if let Some(within) = within
        && now >= until
    {
        return Ok(go_on(
            run,
            step,
            "done",
            Some(format!("The Record did not meet the conditions within {}, so the Enrollment went on without them.", within_words(within))),
            branch_of(branches, &["timed-out", "timeout", "not-met", "no"], 1).as_ref(),
            None,
            Some(json!({ "met": false })),
        ));
    }
    let reason = match within {
        None => "Waiting until the Record meets the conditions; it is looked at again each time the Record changes.".to_owned(),
        Some(_) => format!(
            "Waiting until the Record meets the conditions, at the latest until {}; it is looked at again each time the Record changes.",
            in_words(until, &window_zone(&run.ctx, &run.record, &run.pinned).await?)
        ),
    };
    let mut output = Obj::new();
    output.insert("conditions".into(), json!(true));
    Ok(wait_until(run, step, until, Some(waiting_on("event", &reason, None)), output, &reason))
}

pub async fn wait_for(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let now = timed_now();
    if let Some(conditions) = step.get("conditions") {
        return wait_for_conditions(run, step, conditions).await;
    }
    let step_id = id_of(step);
    let branches = step.get("branches");
    let first = branches.and_then(Value::as_array).and_then(|b| b.first()).cloned();
    if let Some(recurring) = step.get("until").and_then(|u| u.get("recurring")) {
        let zone = window_zone(&run.ctx, &run.record, &run.pinned).await?;
        let planned = if run.check { kept(run, step_id).get("until").and_then(Value::as_str).map(str::to_owned) } else { None };
        if let Some(planned) = planned.and_then(|p| date_parse(&p))
            && planned > now + 1_000
        {
            let reason = format!("Waiting for the window ({}) to open: {}.", window_words(recurring), in_words(planned, &zone));
            let mut output = Obj::new();
            output.insert("zone".into(), json!(zone));
            return Ok(wait_until(run, step, planned, Some(waiting_on("wait", &reason, None)), output, &reason));
        }
        if run.check {
            return Ok(go_on(run, step, "done", Some(format!("The window ({}, {zone} time) opened, so the Enrollment went on.", window_words(recurring))), first.as_ref(), None, None));
        }
        let Some((at, open)) = next_window(recurring, &zone, now) else {
            return Ok(go_on(run, step, "skipped", Some(format!("The window ({}) never opens, so the Enrollment went on.", window_words(recurring))), first.as_ref(), None, None));
        };
        if open {
            return Ok(go_on(run, step, "done", Some(format!("The window ({}, {zone} time) was open, so the Enrollment went on at once.", window_words(recurring))), first.as_ref(), None, None));
        }
        let reason = format!("Waiting for the window ({}) to open: {}.", window_words(recurring), in_words(at, &zone));
        let mut output = Obj::new();
        output.insert("zone".into(), json!(zone));
        return Ok(wait_until(run, step, at, Some(waiting_on("wait", &reason, None)), output, &reason));
    }
    if let Some(event) = step.get("event") {
        let state = if run.check { kept(run, step_id) } else { Obj::new() };
        let within = event.get("within").cloned().unwrap_or(Value::Null);
        let until = match state.get("until").and_then(Value::as_str).filter(|_| run.check) {
            Some(until) => date_parse(until).unwrap_or(now),
            None => now + (n(&within, "amount").unwrap_or(0.0) * unit_ms(s(&within, "unit").unwrap_or("")).unwrap_or(f64::NAN)) as i64,
        };
        let kind = s(event, "kind").unwrap_or("");
        let what = event_words(kind);
        if let Some(met) = state.get("met").filter(|m| !m.is_null()) {
            return Ok(go_on(
                run,
                step,
                "done",
                Some(format!("Got {what} in time.")),
                branch_of(branches, &["happened", "replied", "yes", "opened", "completed", "booked", "clicked"], 0).as_ref(),
                None,
                Some(json!({ "met": met })),
            ));
        }
        if now >= until {
            let bare = what.strip_prefix("a ").or_else(|| what.strip_prefix("the ")).unwrap_or(what);
            return Ok(go_on(run, step, "done", Some(format!("No {bare} came in time.")), branch_of(branches, &["timed-out", "no-reply", "no", "timeout", "not-opened", "not-clicked"], 1).as_ref(), None, None));
        }
        let since = match state.get("since").and_then(Value::as_str) {
            Some(since) => since.to_owned(),
            None => iso(database_now(db_of(&run.ctx)?).await?),
        };
        let by = in_words(until, &window_zone(&run.ctx, &run.record, &run.pinned).await?);
        let mut output = Obj::new();
        output.insert("since".into(), json!(since));
        output.insert("event".into(), json!(kind));
        return Ok(wait_until(run, step, until, Some(waiting_on("event", &format!("Waiting for {what} until {by}."), None)), output, &format!("Waits for {what} until {by}.")));
    }
    let state = if run.check { kept(run, step_id) } else { Obj::new() };
    let zone = window_zone(&run.ctx, &run.record, &run.pinned).await?;
    let until_spec = step.get("until");
    let timed: Option<i64> = match (until_spec, step.get("for")) {
        (None, Some(for_)) => {
            let amount = n(for_, "amount").unwrap_or(0.0);
            let unit = s(for_, "unit").unwrap_or("");
            Some(if unit == "days" { days_later(now, amount as i64, &zone) } else { now + (amount * for_ms(unit).unwrap_or(f64::NAN)) as i64 })
        }
        _ => None,
    };
    let tied = until_spec.and_then(|u| u.get("appointment"));
    let appointment = if tied.is_none() { None } else { state.get("appointment").cloned() };
    let booking = if tied.is_none() { None } else { appointment_now(run).await? };
    let cancelled = match &booking {
        Some(AppointmentNow::Cancelled) => true,
        Some(AppointmentNow::Start(_)) => false,
        None => appointment.as_ref().and_then(|a| a.get("cancelled")) == Some(&Value::Bool(true)),
    };
    if cancelled {
        let replaces = waiting_at(&run.log, step_id);
        return Ok(Done {
            ended: Some(CANCELLED.to_owned()),
            replaces: replaces.map(|r| r as i64),
            ..plain(None, "done", Some("The appointment was cancelled, so the Enrollment ended.".to_owned()))
        });
    }
    let heard = appointment.as_ref().and_then(|a| a.get("start")).and_then(Value::as_str).and_then(date_parse);
    let start = match tied {
        None => None,
        Some(_) => match booking {
            Some(AppointmentNow::Start(at)) => Some(at),
            _ => heard.or_else(|| fact_start(&run.facts)),
        },
    };
    let moved = match (tied, start) {
        (Some(tied), Some(start)) => Some(start + (n(tied, "offsetMinutes").unwrap_or(0.0) * 60_000.0) as i64),
        _ => None,
    };
    let until: Result<Option<i64>, String> = match moved {
        Some(moved) => Ok(Some(moved)),
        None => {
            let field_less = until_spec.and_then(|u| u.get("field")).is_none();
            match state.get("until").and_then(Value::as_str).filter(|_| run.check && field_less) {
                Some(until) => Ok(date_parse(until)),
                None => match timed {
                    Some(timed) => Ok(Some(timed)),
                    None => until_of(run, step, now, &zone),
                },
            }
        }
    };
    let until = match until {
        Ok(Some(until)) => until,
        Ok(None) => return Ok(go_on(run, step, "skipped", Some("The wait names no time to wait for. The Enrollment went on.".to_owned()), first.as_ref(), None, None)),
        Err(none) => return Ok(go_on(run, step, "skipped", Some(format!("{none} The Enrollment went on.")), first.as_ref(), None, None)),
    };
    if until <= now + 1_000 {
        if let (Some(tied), Some(start)) = (tied, start)
            && n(tied, "offsetMinutes").unwrap_or(0.0) < 0.0
            && start <= now
        {
            return Ok(go_on(run, step, "skipped", Some(format!("The appointment had already started ({}), so the wait before it was skipped.", in_words(start, &zone))), first.as_ref(), None, None));
        }
        if let Some(advance) = step.get("advanceWindow") {
            let recurring = advance_of(advance);
            if let Some((at, false)) = next_window(&recurring, &zone, now) {
                let why = format!("The wait is over, but outside the hours it may go on in ({}); the Enrollment goes on {}.", window_words(&recurring), in_words(at, &zone));
                let mut output = Obj::new();
                output.insert("advance".into(), json!(true));
                output.insert("zone".into(), json!(zone));
                return Ok(wait_until(run, step, at, Some(waiting_on("wait", &why, None)), output, &why));
            }
        }
        let reason = if run.check { "The wait is over.".to_owned() } else { format!("The date had passed ({}), so the Enrollment went on at once.", in_words(until, &zone)) };
        return Ok(go_on(run, step, "done", Some(reason), first.as_ref(), None, None));
    }
    let mut output = Obj::new();
    if let Some(appointment) = appointment.filter(truthy) {
        output.insert("appointment".into(), appointment);
    }
    let words = in_words(until, &zone);
    Ok(wait_until(run, step, until, Some(waiting_on("wait", &format!("Waiting until {words}."), None)), output, &format!("Waits until {words}.")))
}

pub async fn drip(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let now = timed_now();
    let every = step.get("every").cloned().unwrap_or(Value::Null);
    let interval = (n(&every, "amount").unwrap_or(0.0) * unit_ms(s(&every, "unit").unwrap_or("")).unwrap_or(f64::NAN)) as i64;
    let pace = format!("at most {} every {}", num(n(step, "batchSize").unwrap_or(f64::NAN)), within_words(&every));
    if run.row.test {
        return Ok(go_on(run, step, "done", Some(format!("A test is let through the drip at once ({pace}).")), None, None, None));
    }
    if run.check {
        let planned = kept(run, id_of(step)).get("release").and_then(Value::as_str).and_then(date_parse);
        if let Some(at) = planned {
            if at > now + 1_000 {
                let reason = format!("Waiting for its batch ({pace}), let on {}.", in_words(at, &window_zone(&run.ctx, &run.record, &run.pinned).await?));
                let mut output = Obj::new();
                output.insert("release".into(), json!(iso(at)));
                return Ok(wait_until(run, step, at, Some(waiting_on("wait", &reason, None)), output, &reason));
            }
            if at + interval > now {
                return Ok(go_on(run, step, "done", Some(format!("Let on with its batch ({pace}).")), None, None, Some(json!({ "release": iso(at) }))));
            }
        }
    }
    let at = batch_place(run, step, now, interval).await?;
    if at <= now + 1_000 {
        return Ok(go_on(run, step, "done", Some(format!("Let on at once with its batch ({pace}).")), None, None, Some(json!({ "release": iso(at) }))));
    }
    let reason = format!("Waiting for its batch ({pace}), let on {}.", in_words(at, &window_zone(&run.ctx, &run.record, &run.pinned).await?));
    let mut output = Obj::new();
    output.insert("release".into(), json!(iso(at)));
    Ok(wait_until(run, step, at, Some(waiting_on("wait", &reason, None)), output, &reason))
}

async fn batch_place(run: &StepRun, step: &Value, now: i64, interval: i64) -> Result<i64, Error> {
    let db = db_of(&run.ctx)?;
    let row = &run.row;
    let key = || vec![Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&row.workflow_id), Param::from(id_of(step))];
    let mut values = key();
    values.push(Param::from(iso(now)));
    db.query(
        "INSERT INTO workflow_drip_batches (sub_account_id, account_id, workflow_id, step_id, release_at, taken) VALUES ($1, $2, $3, $4, $5, 0) ON CONFLICT DO NOTHING",
        &values,
    )
    .await?;
    let rows = db.query("SELECT release_at, taken FROM workflow_drip_batches WHERE sub_account_id = $1 AND account_id = $2 AND workflow_id = $3 AND step_id = $4 FOR UPDATE", &key()).await?;
    let Some(newest) = rows.first() else { return Err(Error::other("a drip step's batch row came back empty")) };
    let last = newest.ms("release_at").unwrap_or(0);
    let taken = newest.i64("taken").unwrap_or(0);
    let joins = (taken as f64) < n(step, "batchSize").unwrap_or(f64::NAN) && last + interval > now;
    let at = if joins { last } else { (last + interval).max(now) };
    let mut values = key();
    values.push(Param::from(iso(at)));
    values.push(Param::from((if joins { taken + 1 } else { 1 }).to_string()));
    db.query("UPDATE workflow_drip_batches SET release_at = $5, taken = $6 WHERE sub_account_id = $1 AND account_id = $2 AND workflow_id = $3 AND step_id = $4", &values).await?;
    Ok(at)
}

pub fn choice_of(step: &Value, body: Option<&Value>) -> Option<usize> {
    let text = crate::js::js_lower_trim(&as_text(body));
    if text.is_empty() {
        return None;
    }
    let choices: Vec<String> = crate::js::strings(step.get("choices"));
    if text.chars().all(|c| c.is_ascii_digit())
        && let Ok(n) = text.parse::<f64>()
        && n >= 1.0
        && n <= choices.len() as f64
    {
        return Some(n as usize - 1);
    }
    choices.iter().position(|choice| crate::js::js_lower_trim(choice) == text)
}

pub async fn interactive(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let now = timed_now();
    let step_id = id_of(step);
    let choices = crate::js::strings(step.get("choices"));
    let branches = step.get("branches");
    let no_answer = || branch_of(branches, &["no-answer", "no answer", "timeout", "none"], choices.len());
    let wait_minutes = n(step, "waitMinutes").unwrap_or(f64::NAN);
    let held = run.check && kept(run, step_id).get("window") == Some(&Value::Bool(true));
    if run.check && !held {
        let state = kept(run, step_id);
        let index = state.get("met").filter(|m| m.is_object()).and_then(|m| m.get("index")).and_then(Value::as_f64);
        if let Some(index) = index
            && index >= 0.0
            && index.fract() == 0.0
            && let Some(choice) = choices.get(index as usize)
        {
            return Ok(go_on(
                run,
                step,
                "done",
                Some(format!("The answer was {choice}.")),
                branch_of(branches, &[choice.as_str()], index as usize).as_ref(),
                None,
                Some(json!({ "choice": choice })),
            ));
        }
        let until = state.get("until").and_then(Value::as_str).map_or(now, |u| date_parse(u).unwrap_or(now));
        if now >= until {
            return Ok(go_on(run, step, "done", Some(format!("No answer came within {} minutes.", num(wait_minutes))), no_answer().as_ref(), None, None));
        }
        let by = in_words(until, &window_zone(&run.ctx, &run.record, &run.pinned).await?);
        return Ok(wait_until(run, step, until, Some(waiting_on("event", &format!("Waiting for an answer until {by}."), None)), state, &format!("Waits for an answer until {by}.")));
    }
    let row = &run.row;
    let (Some("contact"), Some(contact_id)) = (row.record_kind.as_deref(), row.record_id.as_deref()) else {
        return Ok(go_on(run, step, "skipped", Some("There is no Contact to ask.".to_owned()), no_answer().as_ref(), None, None));
    };
    if let Some(shut) = window_shut(&run.ctx, row, &run.pinned, &run.record).await? {
        let mut output = Obj::new();
        output.insert("window".into(), json!(true));
        return Ok(wait_until(run, step, date_parse(&shut.until).unwrap_or(now), Some(waiting_on("send-window", &shut.reason, None)), output, &shut.reason));
    }
    let body = render(s(step, "body").unwrap_or(""), &*run.values, false);
    let channel = s(step, "channel").unwrap_or("");
    let buttons = channel == "live-chat";
    let channel_account_id = step
        .get("channelAccountId")
        .filter(|v| !v.is_null())
        .cloned()
        .or_else(|| run.pinned.definition.get("settings").and_then(|s| s.get("senders")).and_then(|s| s.get("channelAccountIds")).and_then(|ids| ids.get(channel)).cloned());
    let mut input = Map::new();
    input.insert("contactId".into(), json!(contact_id));
    input.insert("channel".into(), json!(channel));
    if buttons {
        input.insert("body".into(), json!(body));
        input.insert("buttons".into(), json!(choices.iter().map(|c| json!({ "text": c, "value": c })).collect::<Vec<_>>()));
    } else {
        let mut lines = vec![body.clone()];
        lines.extend(choices.iter().enumerate().map(|(n, c)| format!("{} {c}", n + 1)));
        input.insert("body".into(), json!(lines.join("\n")));
        input.insert("replies".into(), json!(true));
    }
    if let Some(id) = channel_account_id.filter(truthy) {
        input.insert("channelAccountId".into(), id);
    }
    if !run.pinned.type_.is_empty() {
        input.insert("purpose".into(), json!(run.pinned.type_));
    }
    let input = Value::Object(input);
    let message = act(&run.ctx, "conversations.send", input.clone(), step_id, None, None).await?;
    let message_id = message.get("id").and_then(Value::as_str).map(str::to_owned);
    let until = now + (wait_minutes * 60_000.0) as i64;
    let since = iso(database_now(db_of(&run.ctx)?).await?);
    let by = in_words(until, &window_zone(&run.ctx, &run.record, &run.pinned).await?);
    let mut output = Obj::new();
    output.insert("since".into(), json!(since));
    output.insert("messageId".into(), json!(message_id));
    Ok(Done {
        input,
        message_id,
        ..wait_until(run, step, until, Some(waiting_on("event", &format!("Waiting for an answer until {by}."), None)), output, &format!("Asked; waits for an answer until {by}."))
    })
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

fn has_tag(run: &StepRun, tag: &str) -> bool {
    let Some(Value::Array(tags)) = run.record.get("tags") else { return false };
    tags.iter().any(|t| {
        let name = match t {
            Value::Object(o) if o.contains_key("name") => as_text(o.get("name")),
            other => as_text(Some(other)),
        };
        name.to_lowercase() == tag.to_lowercase()
    })
}

pub fn goal(run: &StepRun, step: &Value) -> Done {
    let condition = step.get("condition").cloned().unwrap_or(Value::Null);
    let tag = s(&condition, "tag");
    let met = tag.is_some_and(|t| has_tag(run, t));
    let step_id = id_of(step);
    if met || (run.check && kept(run, step_id).contains_key("met")) {
        return go_on(run, step, "done", Some("The goal is met.".to_owned()), None, None, None);
    }
    let what = match tag {
        Some(tag) => format!("the tag {tag}"),
        None => format!("a {}", s(&condition, "event").unwrap_or("goal event")),
    };
    match s(step, "whenUnmet") {
        Some("continue") => go_on(run, step, "done", Some(format!("The goal ({what}) is not met; the Enrollment went on.")), None, None, None),
        Some("end") => Done {
            engine_branch: Some(HELD.end.to_owned()),
            ended: Some("goal not met".to_owned()),
            replaces: if run.check { Some(waiting_at(&run.log, step_id).map_or(-1, |r| r as i64)) } else { None },
            ..plain(None, "done", Some(format!("The goal ({what}) is not met, so the Enrollment ended.")))
        },
        _ => wait_until(run, step, timed_now() + LONGEST_WAIT_MS, Some(waiting_on("event", &format!("Waiting until the goal is met: {what}."), None)), Obj::new(), &format!("Waits until the goal is met: {what}.")),
    }
}

fn approval_out(r: &ApprovalRow) -> Obj {
    let mut out = Obj::new();
    out.insert("requestId".into(), json!(r.id));
    out.insert("status".into(), json!(r.status));
    out.insert("comment".into(), json!(r.comment));
    out.insert("decidedBy".into(), r.decided_by.clone());
    out
}

pub async fn approval(run: &StepRun, step: &Value) -> Result<Done, Error> {
    if s(step, "about") == Some("post") {
        return post_approval(run, step).await;
    }
    let row = &run.row;
    let db = db_of(&run.ctx)?;
    let place = Place { sub_account_id: row.sub_account_id.clone(), account_id: row.account_id.clone() };
    let step_id = id_of(step);
    let wait_hours = n(step, "waitHours").unwrap_or(f64::NAN);
    let branches = step.get("branches");
    if !run.check {
        let approvers = crate::js::strings(step.get("approverIds"));
        let mut left: Vec<String> = Vec::new();
        for id in &approvers {
            let user = user_in_sub_account(db, &place, id).await?;
            if !user.ok {
                left.push(if user.name.is_empty() { id.clone() } else { user.name });
            }
        }
        if left.len() == approvers.len() {
            return Ok(Done {
                stops: Some(true),
                ..plain(None, "skipped", Some(format!("No approver this step names is still a User of this Sub-account ({}), so there is no one to ask.", left.join(", "))))
            });
        }
        let request = act(&run.ctx, "workflows.approvals.request", json!({ "enrollmentId": row.id, "stepId": step_id }), step_id, None, None).await?;
        let request_id = as_text(request.get("id"));
        let until = timed_now() + (wait_hours * 3_600_000.0) as i64;
        let subject = render(s(step, "subject").unwrap_or(""), &*run.values, false);
        let mut output = Obj::new();
        output.insert("requestId".into(), request.get("id").cloned().unwrap_or(Value::Null));
        return Ok(wait_until(run, step, until, Some(waiting_on("approval", &format!("Waiting for approval: {subject}"), Some(&request_id))), output, &format!("Asked for approval: {subject}")));
    }
    let state = kept(run, step_id);
    let request_id = state.get("requestId").and_then(Value::as_str).map(str::to_owned);
    let until = state.get("until").and_then(Value::as_str).map_or_else(timed_now, |u| date_parse(u).unwrap_or_else(timed_now));
    let rows = db
        .query(
            &format!("SELECT {APPROVAL_COLUMNS} FROM workflow_approval_requests WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE"),
            &[Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(request_id)],
        )
        .await?;
    let request = rows.first().map(ApprovalRow::from_row);
    if let Some(request) = &request {
        if request.status == "approved" {
            return Ok(go_on(run, step, "done", Some("Approved.".to_owned()), branch_of(branches, &["approved", "approve", "yes"], 0).as_ref(), None, Some(Value::Object(approval_out(request)))));
        }
        if request.status == "rejected" {
            let reason = match request.comment.as_deref().filter(|c| !c.is_empty()) {
                Some(comment) => format!("Rejected: {comment}"),
                None => "Rejected.".to_owned(),
            };
            return Ok(go_on(run, step, "done", Some(reason), branch_of(branches, &["rejected", "reject", "no"], 1).as_ref(), None, Some(Value::Object(approval_out(request)))));
        }
        if request.status == "waiting" && timed_now() < until {
            let mut output = Obj::new();
            output.insert("requestId".into(), json!(request.id));
            return Ok(wait_until(
                run,
                step,
                until,
                Some(waiting_on("approval", &format!("Waiting for approval: {}", request.subject), Some(&request.id))),
                output,
                &format!("Asked for approval: {}", request.subject),
            ));
        }
        if request.status == "waiting" {
            let expired = db
                .query(
                    &format!("UPDATE workflow_approval_requests SET status = 'expired', version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {APPROVAL_COLUMNS}"),
                    &[Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&request.id)],
                )
                .await?;
            if let Some(expired) = expired.first().map(ApprovalRow::from_row) {
                log_approval(&run.ctx, Some(request), &expired);
            }
        }
    }
    let output = match &request {
        Some(request) => {
            let mut out = approval_out(request);
            out.insert("status".into(), json!("expired"));
            Value::Object(out)
        }
        None => Value::Null,
    };
    Ok(go_on(run, step, "done", Some(format!("Nobody answered within {} hours.", num(wait_hours))), branch_of(branches, &["no-answer", "expired", "timeout"], 2).as_ref(), None, Some(output)))
}

async fn post_approval(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let step_id = id_of(step);
    let wait_hours = n(step, "waitHours").unwrap_or(f64::NAN);
    let branches = step.get("branches");
    if !run.check {
        let Some(post_id) = run.facts.get("postId").and_then(Value::as_str).map(str::to_owned) else {
            return Ok(Done { stops: Some(true), ..plain(None, "skipped", Some("This run has no social post to approve: its trigger is not a social post trigger.".to_owned())) });
        };
        let subject = render(s(step, "subject").unwrap_or(""), &*run.values, false);
        let request = act(&run.ctx, POST_APPROVAL_TOOL, json!({ "id": post_id, "approverIds": step.get("approverIds").cloned().unwrap_or(Value::Null), "message": subject }), step_id, None, None).await?;
        let request_id = request.get("requestId").and_then(Value::as_str).or_else(|| request.get("id").and_then(Value::as_str)).map(str::to_owned);
        let Some(request_id) = request_id else { return Err(Error::other("campaigns.approval.request answered no request id")) };
        let until = timed_now() + (wait_hours * 3_600_000.0) as i64;
        let mut output = Obj::new();
        output.insert("requestId".into(), json!(request_id));
        output.insert("postId".into(), json!(post_id));
        output.insert("subject".into(), json!(subject));
        return Ok(wait_until(
            run,
            step,
            until,
            Some(waiting_on("approval", &format!("Waiting for approval of the post: {subject}"), Some(&request_id))),
            output,
            &format!("Asked for approval of the post: {subject}"),
        ));
    }
    let state = kept(run, step_id);
    let request_id = state.get("requestId").and_then(Value::as_str).map(str::to_owned);
    let until = state.get("until").and_then(Value::as_str).map_or_else(timed_now, |u| date_parse(u).unwrap_or_else(timed_now));
    let decided = state.get("decided").and_then(Value::as_object).cloned();
    let post_id = state.get("postId").filter(|p| !p.is_null()).cloned().unwrap_or(Value::Null);
    let out = |status: &str| {
        let mut o = Obj::new();
        o.insert("requestId".into(), json!(request_id));
        o.insert("postId".into(), post_id.clone());
        o.insert("status".into(), json!(status));
        o.insert("comment".into(), decided.as_ref().and_then(|d| d.get("comment")).filter(|c| !c.is_null()).cloned().unwrap_or(Value::Null));
        o.insert("decidedBy".into(), decided.as_ref().and_then(|d| d.get("decidedBy")).filter(|c| !c.is_null()).cloned().unwrap_or(Value::Null));
        Value::Object(o)
    };
    let decision = decided.as_ref().and_then(|d| d.get("decision")).and_then(Value::as_str);
    if decision == Some("approved") {
        return Ok(go_on(run, step, "done", Some("The post was approved.".to_owned()), branch_of(branches, &["approved", "approve", "yes"], 0).as_ref(), None, Some(out("approved"))));
    }
    if decision == Some("rejected") {
        let comment = decided.as_ref().and_then(|d| d.get("comment")).and_then(Value::as_str).filter(|c| !c.is_empty());
        let reason = match comment {
            Some(comment) => format!("The post was rejected: {comment}"),
            None => "The post was rejected.".to_owned(),
        };
        return Ok(go_on(run, step, "done", Some(reason), branch_of(branches, &["rejected", "reject", "no"], 1).as_ref(), None, Some(out("rejected"))));
    }
    if timed_now() < until {
        let subject = match state.get("subject").and_then(Value::as_str) {
            Some(subject) => subject.to_owned(),
            None => render(s(step, "subject").unwrap_or(""), &*run.values, false),
        };
        let mut output = Obj::new();
        output.insert("requestId".into(), json!(request_id));
        output.insert("postId".into(), post_id.clone());
        output.insert("subject".into(), json!(subject));
        return Ok(wait_until(
            run,
            step,
            until,
            Some(waiting_on("approval", &format!("Waiting for approval of the post: {subject}"), request_id.as_deref())),
            output,
            &format!("Asked for approval of the post: {subject}"),
        ));
    }
    Ok(go_on(run, step, "done", Some(format!("Nobody decided on the post within {} hours.", num(wait_hours))), branch_of(branches, &["no-answer", "expired", "timeout"], 2).as_ref(), None, Some(out("waiting"))))
}

pub async fn other_workflows(run: &StepRun, step: &Value, targets: &[(String, String)]) -> Result<Done, Error> {
    let next = s(step, "next");
    let row = &run.row;
    if targets.is_empty() {
        return Ok(plain(next, "skipped", Some("There is no linked Record to act on.".to_owned())));
    }
    let ids: Vec<String> = targets.iter().map(|(id, _)| id.clone()).collect();
    let step_id = id_of(step);
    let workflow_ids = crate::js::strings(step.get("workflowIds"));
    if s(step, "action") == Some("add") {
        let mut done: Vec<Value> = Vec::new();
        let mut refused: Vec<String> = Vec::new();
        let mut setup = false;
        for (n, workflow_id) in workflow_ids.iter().enumerate() {
            match act(&run.ctx, "workflows.enrol", json!({ "workflowId": workflow_id, "recordIds": ids }), &format!("{step_id}.{n}"), None, None).await {
                Ok(out) => done.push(out),
                Err(error) => {
                    let Some(refusal) = Refused::of(&error) else { return Err(error) };
                    refused.push(refusal.message);
                    setup = setup || refusal.setup;
                }
            }
        }
        let input = json!({ "workflowIds": workflow_ids, "recordIds": ids });
        if done.is_empty() {
            let joined = refused.join(" ");
            let reason = if joined.is_empty() { "The step names no workflow.".to_owned() } else { joined };
            return Ok(Done { input, setup, ..plain(next, "skipped", Some(reason)) });
        }
        let output = if done.len() == 1 { done.remove(0) } else { Value::Array(done) };
        return Ok(Done { input, output, ..plain(next, "done", if refused.is_empty() { None } else { Some(refused.join(" ")) }) });
    }
    let db = db_of(&run.ctx)?;
    let only = if s(step, "action") == Some("remove") { Some(workflow_ids) } else { None };
    let active = enrollments_here(
        db,
        "e.account_id = $1 AND e.record_id = ANY ($2::uuid[]) AND e.status = 'active' AND NOT e.test AND e.workflow_id <> $3",
        &[Param::from(&row.account_id), Param::array(&ids), Param::from(&row.workflow_id)],
        false,
        None,
    )
    .await?;
    let leaving: Vec<String> = active.iter().filter(|e| only.as_ref().is_none_or(|only| only.contains(&e.workflow_id))).map(|e| e.id.clone()).collect();
    if leaving.is_empty() {
        return Ok(plain(next, "done", Some("The Record is in no other workflow to take it out of.".to_owned())));
    }
    let out = act(&run.ctx, "workflows.enrollments.remove", json!({ "ids": leaving }), step_id, None, None).await?;
    Ok(Done { input: json!({ "ids": leaving }), output: out, ..plain(next, "done", None) })
}

const WEBHOOK_TIMEOUT_MS: u64 = 10_000;
const WEBHOOK_ANSWER_BYTES: usize = 1024 * 1024;
const WEBHOOK_TRIES: i64 = 3;
const CREDENTIAL_PURPOSE: &str = "workflows.credential";
const MASK: &str = "********";

fn query_masked(url: &str) -> String {
    match url.find('?') {
        None => url.to_owned(),
        Some(at) => format!("{}?{MASK}", &url[..at]),
    }
}

#[derive(Clone)]
struct Opened {
    id: String,
    kind: String,
    secret: String,
    refresh: Option<(String, String)>,
}

async fn open_credential(run: &StepRun, credential_id: &str) -> Result<Result<Opened, String>, Error> {
    let db = db_of(&run.ctx)?;
    let rows = db
        .query(
            "SELECT id, kind, secret_id, refresh_url, refresh_token_id, expires_at FROM workflow_credentials WHERE account_id = $1 AND id = $2 AND deleted_at IS NULL",
            &[Param::from(&run.row.account_id), Param::from(credential_id)],
        )
        .await?;
    let credential = rows.first();
    let Some(secret_id) = credential.and_then(|c| c.str("secret_id")).filter(|s| !s.is_empty()) else {
        return Ok(Err("The credential this step names is gone; choose another and publish again.".to_owned()));
    };
    let Some(credential) = credential else { return Ok(Err("The credential this step names is gone; choose another and publish again.".to_owned())) };
    let Some(secret) = secrets::get(db, &secret_id, CREDENTIAL_PURPOSE).await? else { return Ok(Err("The credential this step names has no secret stored.".to_owned())) };
    let kind = credential.string("kind");
    let mut refresh = None;
    let refresh_url = credential.str("refresh_url").filter(|s| !s.is_empty());
    let refresh_token_id = credential.str("refresh_token_id").filter(|s| !s.is_empty());
    if kind == "oauth2"
        && let Some(expires_at) = credential.ms("expires_at")
        && expires_at <= timed_now() + 30_000
        && let (Some(url), Some(token_id)) = (refresh_url, refresh_token_id)
    {
        let Some(token) = secrets::get(db, &token_id, CREDENTIAL_PURPOSE).await? else { return Ok(Err("The credential's refresh token is missing; store the credential again.".to_owned())) };
        refresh = Some((url, token));
    }
    Ok(Ok(Opened { id: credential.string("id"), kind, secret, refresh }))
}

fn credential_headers(kind: &str, secret: &str) -> Vec<(String, String)> {
    match kind {
        "basic" => vec![("authorization".to_owned(), format!("Basic {}", STANDARD.encode(secret.as_bytes())))],
        "header" => match secret.find(':') {
            Some(at) if at > 0 => vec![(madops_base::z::js_trim(&secret[..at]).to_lowercase(), madops_base::z::js_trim(&secret[at + 1..]).to_owned())],
            _ => vec![("authorization".to_owned(), secret.to_owned())],
        },
        _ => vec![("authorization".to_owned(), format!("Bearer {secret}"))],
    }
}

fn token_of(answer: &FetchAnswer) -> Result<(String, Option<f64>), String> {
    let token: Value = serde_json::from_slice(&answer.body).unwrap_or(Value::Null);
    let access = token.get("access_token").and_then(Value::as_str);
    match access {
        Some(access) if (200..300).contains(&answer.status) => Ok((access.to_owned(), token.get("expires_in").and_then(Value::as_f64))),
        _ => Err(format!("The token could not be refreshed: its address answered {}.", answer.status)),
    }
}

static NOT_CONNECTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bconnect (ECONNREFUSED|EHOSTUNREACH|ENETUNREACH)\b|\bgetaddrinfo (EAI_AGAIN|ENOTFOUND)\b").expect("not connected"));
static PRIVATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)private|loopback|link-local").expect("private"));
static REFUSED_WORDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)refused|not a web address|https only|user name|does not resolve|not one of the hosts").expect("refused words"));
static CONNECTION_WORDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)ECONNREFUSED|connection").expect("connection words"));
static TIMEOUT_WORDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)timed? ?out|abort").expect("timeout words"));

fn answer_value(answer: &FetchAnswer) -> Value {
    json!({ "status": answer.status, "headers": answer.headers, "body": STANDARD.encode(&answer.body) })
}

fn answer_of(value: &Value) -> FetchAnswer {
    FetchAnswer {
        status: value.get("status").and_then(Value::as_u64).unwrap_or(0) as u16,
        status_text: String::new(),
        headers: value
            .get("headers")
            .and_then(Value::as_array)
            .map(|l| l.iter().filter_map(|h| Some((h.get(0)?.as_str()?.to_owned(), h.get(1)?.as_str()?.to_owned()))).collect())
            .unwrap_or_default(),
        body: value.get("body").and_then(Value::as_str).and_then(|b| STANDARD.decode(b).ok()).unwrap_or_default(),
    }
}

fn reach_for(to: &str) -> Option<Reach> {
    let network = network()?;
    let host = whatwg_url(to).map(|u| u.hostname).unwrap_or_default();
    Some(Reach {
        network,
        allow_hosts: [host].into_iter().collect(),
        blocked: Vec::new(),
        max_response_bytes: WEBHOOK_ANSWER_BYTES,
        timeout_ms: Some(WEBHOOK_TIMEOUT_MS),
        stopped: None,
    })
}

pub async fn webhook(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let branches = step.get("branches");
    let success = branch_of(branches, &["success", "ok"], 0);
    let failure = branch_of(branches, &["failure", "failed", "error"], 1);
    let step_id = id_of(step);
    let state = if run.check { kept(run, step_id) } else { Obj::new() };
    let tries = state.get("tries").and_then(Value::as_f64).unwrap_or(0.0) + 1.0;
    let event_id = state.get("eventId").and_then(Value::as_str).map_or_else(new_id, str::to_owned);
    let url = render(s(step, "url").unwrap_or(""), &*run.values, false);
    let body = step.get("body").map(|b| stringify(&render_deep(b, &*run.values)));
    let mut headers: Vec<(String, String)> = step
        .get("headers")
        .and_then(Value::as_object)
        .map(|h| h.iter().map(|(name, value)| (name.to_lowercase(), render(value.as_str().unwrap_or(""), &*run.values, true))).collect())
        .unwrap_or_default();
    if body.is_some() && !headers.iter().any(|(name, _)| name == "content-type") {
        headers.push(("content-type".to_owned(), "application/json".to_owned()));
    }
    headers.push(("webhook-id".to_owned(), event_id.clone()));
    let method = s(step, "method").unwrap_or("").to_owned();
    let mut masked = Map::new();
    for (name, _) in &headers {
        masked.insert(name.clone(), json!(MASK));
    }
    let mut shown = Map::new();
    shown.insert("method".into(), json!(method));
    shown.insert("url".into(), json!(query_masked(&url)));
    shown.insert("headers".into(), Value::Object(masked));
    if let Some(body) = &body {
        shown.insert("body".into(), serde_json::from_str(body).unwrap_or(Value::Null));
    }
    let shown = Value::Object(shown);
    let failed = |reason: String| go_on(run, step, "failed", Some(reason), failure.as_ref(), Some(shown.clone()), None);
    if network().is_none() {
        return Ok(failed("Webhook steps cannot reach the internet here.".to_owned()));
    }
    let Some(host) = whatwg_url(&url).map(|u| u.hostname) else {
        return Ok(failed(format!("\"{}\" is not a web address.", query_masked(&url))));
    };
    if run.ctx.grant_id.is_some() && !run.check {
        let limit = run.ctx.tools().call("send-limits.get", json!({ "grantId": run.ctx.grant_id })).await?;
        let on = match limit {
            CallResult::Ok { data, .. } => s(&data, "effective") == Some("on"),
            CallResult::Err(error) => error.code != ErrorCode::UnknownTool,
        };
        if on {
            ask_person(&run.ctx, &run.row, step, "send-outside-limit", &format!("A webhook request ({method} {url}) from a workflow an agent published, under its Send limit.")).await?;
        }
    }
    let credential = match s(step, "credentialId") {
        None => None,
        Some(id) => match open_credential(run, id).await? {
            Ok(opened) => Some(opened),
            Err(problem) => return Ok(failed(problem)),
        },
    };
    let fresh: Arc<Mutex<Option<(String, Option<f64>)>>> = Arc::new(Mutex::new(None));
    let safe = step.get("safeToRepeat") == Some(&Value::Bool(true));
    let work_fresh = fresh.clone();
    let work_credential = credential.clone();
    let work_url = url.clone();
    let work_method = method.clone();
    let work_body = body.clone();
    let work_headers = headers.clone();
    let outcome = run
        .ctx
        .services
        .outside(
            Box::new(move |_tools| {
                Box::pin(async move {
                    let mut secret = work_credential.as_ref().map(|c| c.secret.clone());
                    if let Some(Some((refresh_url, refresh_token))) = work_credential.as_ref().map(|c| c.refresh.clone()) {
                        let reach = reach_for(&refresh_url).ok_or_else(|| Error::other("Webhook steps cannot reach the internet here."))?;
                        let request = FetchRequest {
                            url: refresh_url.clone(),
                            method: "POST".to_owned(),
                            headers: vec![("content-type".to_owned(), "application/x-www-form-urlencoded".to_owned())],
                            body: Some(
                                form_urlencoded::Serializer::new(String::new())
                                    .append_pair("grant_type", "refresh_token")
                                    .append_pair("refresh_token", &refresh_token)
                                    .finish()
                                    .into_bytes(),
                            ),
                        };
                        let answer = reach_out(&reach, request).await.map_err(|e| Error::other(e.message()))?;
                        let got = token_of(&answer).map_err(|problem| Refused { message: problem, setup: false, code: String::new() }.into_error())?;
                        secret = Some(got.0.clone());
                        if let Ok(mut held) = work_fresh.lock() {
                            *held = Some(got);
                        }
                    }
                    let mut sent = work_headers.clone();
                    if let (Some(credential), Some(secret)) = (&work_credential, &secret) {
                        sent.extend(credential_headers(&credential.kind, secret));
                    }
                    let reach = reach_for(&work_url).ok_or_else(|| Error::other("Webhook steps cannot reach the internet here."))?;
                    let request = FetchRequest { url: work_url.clone(), method: work_method.clone(), headers: sent, body: work_body.map(String::into_bytes) };
                    let answer = reach_out(&reach, request).await.map_err(|e| Error::other(e.message()))?;
                    Ok(answer_value(&answer))
                })
            }),
            Some(OutsideOptions {
                limit_seconds: None,
                again: if safe {
                    Ok(madops_base::context::OutsideAgain::ChecksFirst)
                } else {
                    Err("its author did not mark the webhook safe to repeat, and a request that may have arrived is not sent again".to_owned())
                },
            }),
        )
        .await;
    let answer = match outcome {
        Ok(value) => Ok(answer_of(&value)),
        Err(error) => match Refused::of(&error) {
            Some(refused) => return Ok(failed(refused.message)),
            None => Err(error),
        },
    };
    let renewed = fresh.lock().ok().and_then(|held| held.clone());
    if let (Some((token, expires_in)), Some(credential)) = (renewed, &credential) {
        let db = db_of(&run.ctx)?;
        let secret_id = secrets::put(db, PutSecret { purpose: CREDENTIAL_PURPOSE.to_owned(), value: token, sub_account_id: None }).await?;
        db.query(
            "UPDATE workflow_credentials SET secret_id = $3, expires_at = $4, version = version + 1 WHERE account_id = $1 AND id = $2",
            &[Param::from(&run.row.account_id), Param::from(&credential.id), Param::from(&secret_id), Param::from(expires_in.map(|e| iso(timed_now() + (e * 1000.0) as i64)))],
        )
        .await?;
    }
    let again = |reason: String| -> Done {
        if tries >= WEBHOOK_TRIES as f64 {
            return failed(format!("{reason} It was tried {WEBHOOK_TRIES} times."));
        }
        let seconds = 2_f64.powf(tries - 1.0);
        let until = timed_now() + (1_000.0 * seconds) as i64;
        let mut output = Obj::new();
        output.insert("eventId".into(), json!(event_id));
        output.insert("tries".into(), crate::js::num_value(tries));
        wait_until(run, step, until, None, output, &format!("{reason} Trying again in {} {}.", num(seconds), if seconds == 1.0 { "second" } else { "seconds" }))
    };
    let answer = match answer {
        Ok(answer) => answer,
        Err(error) => {
            let message = match &error {
                Error::Tool(e) => e.message.clone(),
                other => other.to_string(),
            };
            if PRIVATE.is_match(&message) {
                return Ok(failed(format!("Private address not allowed: {host} points at a private address, which webhook steps never reach.")));
            }
            if REFUSED_WORDS.is_match(&message) && !CONNECTION_WORDS.is_match(&message) {
                return Ok(failed(message));
            }
            if NOT_CONNECTED.is_match(&message) {
                return Ok(again(format!("{host} could not be reached ({message}).")));
            }
            let what = if TIMEOUT_WORDS.is_match(&message) { "did not answer in time".to_owned() } else { format!("cut the connection ({message})") };
            return Ok(if safe { again(format!("{host} {what}.")) } else { failed(format!("{host} {what}. Its outcome is unknown: the request may have arrived, so it is not sent again.")) });
        }
    };
    let text_body = String::from_utf8_lossy(&answer.body).into_owned();
    let parsed = if text_body.is_empty() { Value::Null } else { serde_json::from_str(&text_body).unwrap_or_else(|_| json!(text_body)) };
    let output = json!({ "status": answer.status, "body": parsed });
    if (300..400).contains(&answer.status) {
        let location = answer.headers.iter().find(|(name, _)| name.to_lowercase() == "location").map(|(_, v)| v.clone()).filter(|l| !l.is_empty());
        let to = location.map(|l| format!(" to {l}")).unwrap_or_default();
        return Ok(failed(format!("{host} answered with a redirect ({}{to}), which webhook steps do not follow.", answer.status)));
    }
    if answer.status == 429 || answer.status >= 500 {
        return Ok(again(format!("{host} answered {}.", answer.status)));
    }
    if answer.status >= 400 {
        return Ok(go_on(run, step, "failed", Some(format!("{host} answered {}.", answer.status)), failure.as_ref(), Some(shown.clone()), Some(output)));
    }
    Ok(go_on(run, step, "done", None, success.as_ref(), Some(shown.clone()), Some(output)))
}

pub async fn comment_reply(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let next = s(step, "next");
    let facts = &run.facts;
    let conversation_id = facts.get("conversationId").and_then(Value::as_str);
    let comment_id = facts.get("commentId").and_then(Value::as_str);
    let (Some(conversation_id), Some(comment_id)) = (conversation_id, comment_id) else {
        return Ok(plain(next, "skipped", Some("There is no comment to reply to: the run did not start from a comment.".to_owned())));
    };
    let mut base = Map::new();
    base.insert("conversationId".into(), json!(conversation_id));
    base.insert("commentId".into(), json!(comment_id));
    if let Some(channel) = facts.get("channel").and_then(Value::as_str) {
        base.insert("channel".into(), json!(channel));
    }
    if let Some(account) = facts.get("channelAccountId").and_then(Value::as_str) {
        base.insert("channelAccountId".into(), json!(account));
    }
    if !run.pinned.type_.is_empty() {
        base.insert("purpose".into(), json!(run.pinned.type_));
    }
    let mut parts: Vec<(&str, String)> = Vec::new();
    if let Some(public) = s(step, "publicReply").filter(|p| !p.is_empty()) {
        parts.push(("public", render(public, &*run.values, false)));
    }
    if let Some(private) = s(step, "privateMessage").filter(|p| !p.is_empty()) {
        parts.push(("private", render(private, &*run.values, false)));
    }
    if parts.is_empty() {
        return Ok(plain(next, "skipped", Some("The step has no reply to send.".to_owned())));
    }
    let step_id = id_of(step);
    let mut sent: Vec<Value> = Vec::new();
    let mut refused: Vec<String> = Vec::new();
    for (reply, body) in &parts {
        let mut input = base.clone();
        input.insert("reply".into(), json!(reply));
        input.insert("body".into(), json!(body));
        match act(&run.ctx, "conversations.send", Value::Object(input), &format!("{step_id}.{reply}"), None, None).await {
            Ok(out) => sent.push(out),
            Err(error) => {
                let Some(refusal) = Refused::of(&error) else { return Err(error) };
                refused.push(format!("The {reply} reply was not sent: {}", refusal.message));
            }
        }
    }
    let input = Value::Array(
        parts
            .iter()
            .map(|(reply, body)| {
                let mut o = base.clone();
                o.insert("reply".into(), json!(reply));
                o.insert("body".into(), json!(body));
                Value::Object(o)
            })
            .collect(),
    );
    if sent.is_empty() {
        return Ok(Done { input, ..plain(next, "skipped", Some(refused.join(" "))) });
    }
    let queued = sent.iter().find(|m| s(m, "status") == Some("queued") && m.get("id").is_some_and(Value::is_string)).and_then(|m| s(m, "id")).map(str::to_owned);
    let output = if sent.len() == 1 { sent[0].clone() } else { Value::Array(sent) };
    if let Some(queued) = queued
        && waits_for_send(step)
    {
        return Ok(Done {
            input,
            output,
            message_id: Some(queued),
            next: Some(step_id.to_owned()),
            engine_branch: Some(SEND_BRANCH.sending.to_owned()),
            ..plain(next, "waiting", Some("Sending: waiting for the network to take the reply.".to_owned()))
        });
    }
    Ok(Done { input, output, ..plain(next, "done", if refused.is_empty() { None } else { Some(refused.join(" ")) }) })
}

fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.max(b) }
}

pub async fn channel_window(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let row = &run.row;
    let facts = &run.facts;
    let branches = step.get("branches");
    let open = branch_of(branches, &["open"], 0);
    let closed = branch_of(branches, &["closed"], 1);
    let contact_id = if row.record_kind.as_deref() == Some("contact") { row.record_id.clone() } else { facts.get("contactId").and_then(Value::as_str).map(str::to_owned) };
    let channel = s(step, "channel").unwrap_or("");
    let listed = data_of(run.ctx.tools().call("channels.list", json!({ "channel": channel })).await?)?;
    let rules = listed.get("channels").and_then(Value::as_array).and_then(|l| l.first()).cloned();
    let hours = rules.as_ref().and_then(|r| r.get("replyWindowHours")).and_then(Value::as_f64);
    let Some(hours) = hours else {
        return Ok(go_on(run, step, "done", Some(format!("{channel} has no reply window.")), open.as_ref(), None, None));
    };
    let Some(contact_id) = contact_id else {
        return Ok(go_on(run, step, "done", Some("There is no Contact whose window to check.".to_owned()), closed.as_ref(), None, None));
    };
    let account_id: Option<String> = match step.get("channelAccountId").filter(|v| !v.is_null()) {
        Some(id) => id.as_str().map(str::to_owned),
        None => run
            .pinned
            .definition
            .get("settings")
            .and_then(|s| s.get("senders"))
            .and_then(|s| s.get("channelAccountIds"))
            .and_then(|ids| ids.get(channel))
            .and_then(Value::as_str)
            .map(str::to_owned),
    };
    let mut filter = Map::new();
    filter.insert("contactId".into(), json!(contact_id));
    filter.insert("channel".into(), json!(channel));
    if let Some(account) = account_id.as_ref().filter(|a| !a.is_empty()) {
        filter.insert("channelAccountId".into(), json!(account));
    }
    let listed = data_of(run.ctx.tools().call("conversations.list", json!({ "filter": filter, "limit": 50 })).await?)?;
    let mut last = f64::NEG_INFINITY;
    for conversation in listed.get("conversations").and_then(Value::as_array).cloned().unwrap_or_default() {
        let mut cursor: Option<String> = None;
        for _ in 0..10 {
            let mut ask = Map::new();
            ask.insert("conversationId".into(), conversation.get("id").cloned().unwrap_or(Value::Null));
            ask.insert("limit".into(), json!(200));
            if let Some(cursor) = cursor.as_ref().filter(|c| !c.is_empty()) {
                ask.insert("cursor".into(), json!(cursor));
            }
            let got = data_of(run.ctx.tools().call("conversations.messages.list", Value::Object(ask)).await?)?;
            for m in got.get("messages").and_then(Value::as_array).cloned().unwrap_or_default() {
                let from_account = match &account_id {
                    None => true,
                    Some(account) => s(&m, "channelAccountId") == Some(account.as_str()),
                };
                if s(&m, "direction") == Some("inbound") && m.get("comment") == Some(&Value::Null) && from_account {
                    let at = s(&m, "at").and_then(date_parse).map_or(f64::NAN, |at| at as f64);
                    last = js_max(last, at);
                }
            }
            let next = got.get("cursor");
            cursor = next.and_then(Value::as_str).map(str::to_owned);
            if next == Some(&Value::Null) {
                break;
            }
        }
    }
    let age = timed_now() as f64 - last;
    let input = json!({ "channel": channel, "channelAccountId": account_id, "lastWrote": if last.is_finite() { json!(iso(last as i64)) } else { Value::Null } });
    let hours_text = num(hours);
    if age <= hours * 3_600_000.0 {
        return Ok(go_on(run, step, "done", Some(format!("The {hours_text}-hour window is open.")), open.as_ref(), Some(input), None));
    }
    let reason = if last.is_finite() {
        format!("The {hours_text}-hour window is closed: the person last wrote more than {hours_text} hours ago.")
    } else {
        format!("The {hours_text}-hour window is closed: the person never wrote.")
    };
    Ok(go_on(run, step, "done", Some(reason), closed.as_ref(), Some(input), None))
}
