// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock, Mutex};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::Datelike;
use madops_base::context::{CallResult, Ctx, OutsideOptions};
use madops_base::db::{Db, Param, database_now};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError, fields_in_words};
use madops_base::front::start::whatwg_url;
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::secrets;
use madops_base::record::Place;
use madops_base::record::changes::field_label;
use madops_base::record::fields::{LoadFields, check_value, hidden_keys, load_fields};
use madops_base::record::filter::{FilterEnvOptions, QueryOptions, Reader, filter_env, is_money_field, operators_for, query_records, value_holds};
use madops_base::record::merge::{MergeSpot, fill_blank};
use madops_base::record::merge_fields::{INSTANT, contact_phone_field, custom_value_field};
use madops_base::record::search::says;
use madops_base::record::tags::tags_called;
use madops_base::record::util::place_of;
use madops_base::secrets::PutSecret;
use madops_base::seams::code_runtime::{FetchAnswer, FetchRequest, NetworkIssue, Reach, ReachFailure, reach_out_detailed};
use madops_base::shared::only_merge_field;
use madops_base::shared::local_time::{LocalUnit, add_days, date_of, instant_at, is_local_date, is_time_zone, next_first_date, offset_at, weekday_of};
use madops_base::shared::phone::{contact_zone, zone_from_home};
use madops_base::url::form_urlencoded;
use madops_base::z::{self, js_trim, number_string};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::approvals::{APPROVAL_COLUMNS, ApprovalRow, answerers, log_approval, names_of_users, tell_answerers};
use crate::catalogue::POST_APPROVAL_TOOL;
use crate::definition::{FlatCondition, StepValues, WORKFLOW_FIELDS, choice_path, conditions, merge_fields, met_path, render, render_deep, steps_of};
use crate::enrollments::{ALREADY_ACTIVE, EnrollmentRow, StepRuns, enrollments_here};
use crate::js::{Obj, text as as_text};
use crate::listen::PAID_WAITS;
use crate::program::{HELD, LONGEST_WAIT_MS, Pinned, SEND_BRANCH, waits_for_send};
use crate::store::db_of;
use crate::timed::timed_now;
use crate::tools::appointments::{AppointmentNow, CANCELLED, GIVEN, NO_DATE, fact_start, known_since, tied_minutes, tied_offset, WAITED_FOR, waited_for};
use crate::tools::acting::{Done, Refused, act, ask_person, data_of, plain, refuse};
use crate::tools::common::{catalogue, network};
use crate::tools::plans::answering;
use crate::tools::plans::none_linked;
use crate::tools::windows::{in_words, window_shut};
use madops_base::js::truthy;
use madops_base::json::str_of as s;

pub type Values = Arc<dyn Fn(&str, Option<&MergeSpot>) -> Option<Value> + Send + Sync>;
pub type Untrusted = Arc<dyn Fn(&str) -> bool + Send + Sync>;

pub struct StepRun {
    pub ctx: Ctx,
    pub row: EnrollmentRow,
    pub pinned: Arc<Pinned>,
    pub record: Obj,
    pub contact: Obj,
    pub contact_id: Option<String>,
    pub values: Values,
    pub untrusted: Untrusted,
    pub facts: Obj,
    pub unproven: bool,
    pub log: Arc<[Value]>,
    pub check: bool,
    pub test: bool,
    pub held: Option<StepRuns>,
    pub appointment: Option<AppointmentNow>,
}

pub const UNPROVEN: &str = "The person hasn't proved who they are, so the answer was not sent.";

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

pub fn path_of<'a>(step: &'a Value, id: &str) -> Option<&'a Value> {
    step.get("branches")?.as_array()?.iter().find(|b| s(b, "id") == Some(id))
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

fn is_written(definition: &Value, field: &str) -> bool {
    match field.strip_prefix("steps.").and_then(|output| output.split_once('.')) {
        Some((id, "comment")) => steps_of(definition).iter().any(|step| id_of(step) == id && s(step, "kind") == Some("interactive")),
        _ => matches!(field.strip_prefix("trigger.").unwrap_or(field), "body" | "text" | "transcript"),
    }
}

pub async fn fact_holds(db: &Db, place: &Place, definition: &Value, value: Option<&Value>, leaf: &FlatCondition) -> Result<bool, Error> {
    if let (true, "contains", Some(Value::String(said))) = (is_written(definition, &leaf.field), leaf.op.as_str(), value) {
        let phrases = match &leaf.value {
            Some(Value::String(phrase)) => vec![phrase.clone()],
            list => crate::js::strings(list.as_ref()),
        };
        if phrases.iter().any(|p| !js_trim(p).is_empty()) {
            return Ok(phrases.iter().any(|phrase| !js_trim(phrase).is_empty() && says(said, phrase)));
        }
    }
    value_holds(db, place, value, &leaf.field, &leaf.op, leaf.value.as_ref()).await
}

fn unjudged(field: &str, why: &str) -> Error {
    Refused { message: format!("The condition on {field} cannot be judged: {why}"), setup: true, code: String::new() }.into_error()
}

fn compared(run: &StepRun, want: &Value, millionths: bool) -> Value {
    let values = |name: &str, spot: Option<&MergeSpot>| -> Option<Value> {
        let fact = name.strip_suffix(".money").filter(|fact| millionths && fact.starts_with("trigger."));
        let amount = fact.and_then(|fact| (run.values)(fact, None)).filter(|v| v.is_number() || v.get("amountMicros").is_some());
        amount.or_else(|| (run.values)(name, spot))
    };
    let field = want.as_str().and_then(|text| only_merge_field(text, WORKFLOW_FIELDS)).filter(|only| only.fallback.is_none());
    let value = match field {
        Some(only) => values(&only.field, None).unwrap_or(json!("")),
        None => render_deep(want, &values),
    };
    value.get("amountMicros").cloned().unwrap_or(value)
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
        let Some(mut leaf) = conditions(node).into_iter().next() else { return Ok(false) };
        let want = leaf.value.take();
        let row = &run.row;
        let place = Place { sub_account_id: row.sub_account_id.clone(), account_id: row.account_id.clone() };
        if leaf.field.starts_with("trigger.") || leaf.field.starts_with("steps.") {
            let amount = (run.values)(&leaf.field, Some(&MergeSpot { as_data: true, as_money: true, ..MergeSpot::default() })).is_some_and(|v| v.get("amountMicros").is_some());
            leaf.value = want.map(|want| compared(run, &want, amount && !leaf.field.ends_with(".money")));
            return match fact_holds(db_of(&run.ctx)?, &place, &run.pinned.definition, (run.values)(&leaf.field, None).as_ref(), &leaf).await {
                Err(Error::Tool(error)) if error.code == ErrorCode::InvalidInput => Err(unjudged(&leaf.field, &error.message)),
                judged => judged,
            };
        }
        let db = db_of(&run.ctx)?;
        let gone = || "the field no longer exists.".to_owned();
        let mut why: Option<String> = None;
        let own = row.record_kind.as_deref().zip(row.record_id.as_deref()).filter(|(kind, _)| *kind != "contact");
        for (kind, id) in run.contact_id.as_deref().map(|id| ("contact", id)).into_iter().chain(own) {
            let Some(field) = leaf.field_on(kind, row.record_kind.as_deref() == Some(kind)).map(str::to_owned) else { continue };
            let mut filter = json!({ "field": field, "op": leaf.op });
            let env = filter_env(db, &place, kind, Reader::Context(&run.ctx), FilterEnvOptions::default()).await?;
            if env.hidden.contains(&field) {
                return Err(Error::Tool(ToolError::new(
                    ErrorCode::Forbidden,
                    format!("The publisher's Role hides the field \"{field}\", so this step cannot read it to choose a branch. Someone whose Role sees it must publish the workflow again."),
                )));
            }
            if let Some(want) = &want {
                filter["value"] = compared(run, want, is_money_field(&env, &field, "field").unwrap_or(false));
            }
            let options = QueryOptions { filter: Some(&filter), ids: Some(vec![id.to_owned()]), limit: Some(1), ..QueryOptions::default() };
            match query_records(db, &env, &run.ctx.visibility, &options).await {
                Ok(found) if !found.broken.is_empty() => why = why.or_else(|| Some(gone())),
                Ok(found) => return Ok(found.ids.iter().any(|found| found == id)),
                Err(Error::Tool(error)) if error.code == ErrorCode::InvalidInput => {
                    why = if operators_for(&env, &field, "field").is_ok() { Some(error.message) } else { why.or_else(|| Some(gone())) };
                }
                Err(error) => return Err(error),
            }
        }
        why.map_or(Ok(false), |why| Err(unjudged(&leaf.field, &why)))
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
        .find(|b| crate::js::strings(b.get("values")).iter().any(|v| render(v, &*run.values, true).to_lowercase() == value))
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
    let options = render_deep(step.get("options").unwrap_or(&json!({})), &*run.values).as_object().cloned().unwrap_or_default();
    let shown = json!({ "inputs": inputs, "options": options });
    if op.starts_with("number.")
        && let Some(bad) = inputs.iter().find(|v| !empty(Some(v)) && !js_number(Some(v)).is_finite())
    {
        return Ok(Done {
            refused: true,
            input: shown,
            ..plain(next, "skipped", Some(format!("\"{}\" is not a number, so {op} cannot use it; nothing was written.", as_text(Some(bad)))))
        });
    }
    let value = if op.starts_with("date.") && empty(inputs.first()) {
        Value::Null
    } else {
        match format(op, &inputs, &options) {
            Ok(value) => value,
            Err(message) => return Ok(Done { refused: true, input: shown, ..plain(next, "skipped", Some(message)) }),
        }
    };
    let overflow = op.starts_with("number.") && value.is_null();
    if let Some(write_to) = s(step, "writeTo")
        && let (Some(id), Some(kind)) = (&run.row.record_id, &run.row.record_kind)
        && (overflow || !empty(Some(&value)))
    {
        if overflow {
            return Ok(Done { refused: true, ..plain(next, "skipped", Some(overflow_reason(run, kind, id, write_to).await?)) });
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

pub fn for_ms(unit: &str) -> Option<f64> {
    if unit == "seconds" { Some(1_000.0) } else { unit_ms(unit) }
}

const WEEKDAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

async fn appointment_zone(run: &StepRun) -> Result<String, Error> {
    match &run.appointment {
        Some(AppointmentNow::On(visit)) => Ok(visit.zone.clone()),
        _ => window_zone(&run.ctx, &run.contact, &run.pinned).await,
    }
}

pub async fn late_send(run: &StepRun, step: &Value) -> Result<Option<Done>, Error> {
    let steps = crate::definition::steps_of(&run.pinned.definition);
    let tied_of = |entry: &Value| steps.iter().find(|w| s(w, "id") == s(entry, "stepId") && tied_minutes(w).is_some());
    let Some((latest, tied)) = run.log.iter().rev().find_map(|entry| Some((entry, tied_of(entry)?))) else { return Ok(None) };
    let next = s(step, "next");
    if matches!(run.appointment, Some(AppointmentNow::Cancelled)) {
        return Ok(Some(Done {
            next: None,
            ended: Some(CANCELLED.to_owned()),
            ..plain(next, "skipped", Some("Not sent: the appointment was cancelled, so the Enrollment ended.".to_owned()))
        }));
    }
    if matches!(run.appointment, Some(AppointmentNow::Given)) {
        return Ok(Some(Done {
            next: None,
            ended: Some(GIVEN.to_owned()),
            ..plain(next, "skipped", Some("Not sent: the appointment is another Contact's now, so the Enrollment ended.".to_owned()))
        }));
    }
    let Some(start) = fact_start(&run.facts) else { return Ok(None) };
    let offset = tied_offset(tied, start, &appointment_zone(run).await?).unwrap_or(0);
    if offset < 0 && start <= timed_now() {
        let zone = window_zone(&run.ctx, &run.contact, &run.pinned).await?;
        return Ok(Some(plain(next, "skipped", Some(format!("Not sent: the appointment had already started ({}), so this reminder before it was skipped.", in_words(start, &zone))))));
    }
    if offset < 0
        && let Some(entered) = known_since(&run.log)
        && start + offset <= entered
        && !run.log.iter().rev().take_while(|entry| !std::ptr::eq(*entry, latest)).any(|entry| steps.iter().any(|w| s(w, "kind") == Some("wait") && s(w, "id") == s(entry, "stepId")))
    {
        return Ok(Some(plain(next, "skipped", Some("Not sent: the time for this reminder had passed when the appointment was booked or moved.".to_owned()))));
    }
    Ok(None)
}

pub async fn no_date_words(ctx: &Ctx, row: &EnrollmentRow, field: &str) -> Result<String, Error> {
    let defs = load_fields(db_of(ctx)?, &place_of(&ctx.tenant)?, row.record_kind.as_deref(), LoadFields::default()).await?;
    Ok(format!("The field {} is empty, so the Enrollment stopped here. It goes on once a date is filled in.", field_label(&defs, field)))
}

fn day_in(run: &StepRun, field: &Value, zone: &str) -> Option<String> {
    let name = s(field, "name").unwrap_or("");
    let raw = (run.values)(&format!("record.{name}"), None).filter(|v| !v.is_null()).or_else(|| (run.values)(&format!("record.fields.{name}"), None));
    let text = as_text(raw.as_ref());
    if let Some(at) = date_parse(&text).filter(|_| INSTANT.is_match(&text)) {
        return Some(date_of(at, zone).into_string());
    }
    let day: String = text.chars().take(10).collect();
    is_local_date(&day).then_some(day)
}

fn until_of(run: &StepRun, step: &Value, now: i64, zone: &str) -> Result<Option<i64>, String> {
    let empty_until = json!({});
    let until = step.get("until").unwrap_or(&empty_until);
    if let Some(at) = until.get("at") {
        return Ok(at.as_str().and_then(date_parse));
    }
    if let Some(field) = until.get("field") {
        let Some(day) = day_in(run, field, zone) else { return Err("There is no date to wait for.".to_owned()) };
        let offset = n(field, "offsetDays").unwrap_or(0.0) as i64;
        return Ok(Some(instant_at(&add_days(&day, offset), s(until, "time").unwrap_or("09:00"), zone)));
    }
    if until.get("appointment").is_some() {
        return Err("There is no appointment to wait for.".to_owned());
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

async fn invoice_awaited(run: &StepRun, kind: &str) -> Result<Value, Error> {
    if run.test {
        return Ok(json!({ "state": "unpaid" }));
    }
    let steps = steps_of(&run.pinned.definition);
    let made = run.log.iter().rev().find_map(|entry| {
        let by = steps.iter().find(|step| step.get("id") == entry.get("stepId"))?;
        let link = s(by, "tool") == Some("payments.payment-link.send");
        let makes = link || s(by, "kind") == Some("invoice") || s(by, "tool") == Some("payments.invoices.create");
        let output = entry.get("output").filter(|_| makes && s(by, "document") != Some("estimate"))?;
        s(if link { output.get("invoice")? } else { output }, "id").map(str::to_owned)
    });
    let fact = |name: &str| s_of(&run.facts, name);
    let deal = run.row.record_id.clone().filter(|_| run.row.record_kind.as_deref() == Some("opportunity"));
    let mut ask = Map::new();
    ask.insert("part".into(), json!(if kind == "deposit-paid" { "deposit" } else { "all" }));
    ask.insert("since".into(), json!(run.row.started_at));
    for (name, id) in [("invoiceId", made.or_else(|| fact("invoiceId"))), ("opportunityId", deal.or_else(|| fact("opportunityId"))), ("contactId", run.contact_id.clone())] {
        if let Some(id) = id {
            ask.insert(name.into(), json!(id));
        }
    }
    data_of(run.ctx.tools().call("payments.invoices.awaited", Value::Object(ask)).await?)
}

async fn visits_used_up(run: &StepRun, event: &Value) -> Result<bool, Error> {
    let Some(contact_id) = run.contact_id.clone().filter(|_| !run.test) else { return Ok(false) };
    let CallResult::Ok { data: found, .. } = run.ctx.tools().call("memberships.visits.list", json!({ "contactIds": [contact_id], "history": true })).await? else { return Ok(false) };
    let now = &found["balances"][0];
    let last = found["history"].as_array().into_iter().flatten().find(|entry| s(entry, "kind") != Some("grant"));
    Ok(now["left"] == 0
        && now["unlimited"] == false
        && last.is_some_and(|last| {
            s(last, "kind") == Some("used") && s(last, "at").and_then(date_parse) >= date_parse(&run.row.started_at) && event.get("offerId").is_none_or(|id| last["offerId"] == *id)
        }))
}

fn s_of(facts: &Obj, name: &str) -> Option<String> {
    facts.get(name).and_then(Value::as_str).filter(|value| !value.is_empty()).map(str::to_owned)
}

fn event_words(kind: &str) -> &'static str {
    match kind {
        "reply" => "a reply",
        "email-open" => "the email to be opened",
        "task-completed" => "the Task to be completed",
        "appointment-booked" => "an appointment",
        "user-reply" => "a User's reply to the Contact",
        "link-click" => "a click on the link",
        "visits-ended" => "the end of the class visits",
        "deposit-paid" => "the deposit",
        "invoice-paid" => "the invoice to be paid",
        _ => "undefined",
    }
}

pub async fn window_zone(ctx: &Ctx, contact: &Obj, pinned: &Pinned) -> Result<String, Error> {
    let named = pinned.definition.get("settings").and_then(|s| s.get("timeZone")).and_then(Value::as_str).unwrap_or("");
    if named != "contact" && named != "sub-account" && is_time_zone(named) {
        return Ok(named.to_owned());
    }
    let phone = contact.get("phone").and_then(Value::as_str).filter(|_| named != "sub-account");
    let own = if named == "sub-account" { None } else { contact_zone(contact.get("timeZone").and_then(Value::as_str), phone, ctx.now()) };
    if let Some(own) = own {
        return Ok(own);
    }
    let setting = ctx.tools().call("settings.get", json!({ "key": "general.time-zone" })).await?;
    let value = match setting {
        CallResult::Ok { data, .. } => data.get("value").and_then(Value::as_str).map(str::to_owned),
        CallResult::Err(_) => None,
    };
    Ok(zone_from_home(phone, contact.get("address"), &value.filter(|v| is_time_zone(v)).unwrap_or_else(|| "UTC".to_owned()), ctx.now()))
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
    if condition_holds(run, conditions.get("filter")).await? {
        let reason = if run.check { "The Record now meets the conditions, so the Enrollment went on." } else { "The Record already met the conditions, so the Enrollment went on at once." };
        return Ok(go_on(run, step, "done", Some(reason.to_owned()), path_of(step, met_path(step)), None, Some(json!({ "met": true }))));
    }
    if let Some(within) = within
        && now >= until
    {
        return Ok(go_on(
            run,
            step,
            "done",
            Some(format!("The Record did not meet the conditions within {}, so the Enrollment went on without them.", within_words(within))),
            path_of(step, "timed-out"),
            None,
            Some(json!({ "met": false })),
        ));
    }
    let reason = match within {
        None => "Waiting until the Record meets the conditions; it is looked at again each time the Record changes.".to_owned(),
        Some(_) => format!(
            "Waiting until the Record meets the conditions, at the latest until {}; it is looked at again each time the Record changes.",
            in_words(until, &window_zone(&run.ctx, &run.contact, &run.pinned).await?)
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
    let first = path_of(step, met_path(step));
    if let Some(recurring) = step.get("until").and_then(|u| u.get("recurring")) {
        let zone = window_zone(&run.ctx, &run.contact, &run.pinned).await?;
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
            return Ok(go_on(run, step, "done", Some(format!("The window ({}, {zone} time) opened, so the Enrollment went on.", window_words(recurring))), first, None, None));
        }
        let Some((at, open)) = next_window(recurring, &zone, now) else {
            return Ok(go_on(run, step, "skipped", Some(format!("The window ({}) never opens, so the Enrollment went on.", window_words(recurring))), first, None, None));
        };
        if open {
            return Ok(go_on(run, step, "done", Some(format!("The window ({}, {zone} time) was open, so the Enrollment went on at once.", window_words(recurring))), first, None, None));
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
        let mut on_its_way = None;
        if PAID_WAITS.contains(&kind) {
            let invoice = invoice_awaited(run, kind).await?;
            let named = s(&invoice, "number").map_or_else(|| "the invoice".to_owned(), |number| format!("invoice {number}"));
            let part = if kind == "deposit-paid" { format!("The deposit of {named}") } else { format!("{}{}", named[..1].to_uppercase(), &named[1..]) };
            match s(&invoice, "state") {
                Some("paid") => return Ok(go_on(run, step, "done", Some(format!("{part} is paid.")), first, None, None)),
                Some(over @ ("voided" | "closed")) => {
                    let replaces = waiting_at(&run.log, step_id).map(|at| at as i64);
                    return Ok(Done { ended: Some(format!("invoice {over}")), replaces, ..plain(None, "done", Some(format!("{part} will not be paid: the invoice was {over}, so the Enrollment ended."))) });
                }
                Some("on-its-way") => on_its_way = Some(format!("{part} is on its way from the bank, so the Enrollment waits for it.")),
                found if now >= until => {
                    let why = if found == Some("none") { "This Contact and their Opportunity have no open invoice, so nothing was paid in time.".to_owned() } else { format!("{part} was not paid in time.") };
                    return Ok(go_on(run, step, "done", Some(why), path_of(step, "timed-out"), None, None));
                }
                _ => {}
            }
        } else if let Some(met) = state.get("met").filter(|m| !m.is_null()) {
            return Ok(go_on(
                run,
                step,
                "done",
                Some(format!("Got {what} in time.")),
                path_of(step, met_path(step)),
                None,
                Some(json!({ "met": met })),
            ));
        }
        if kind == "visits-ended" && !run.check && visits_used_up(run, event).await? {
            return Ok(go_on(run, step, "done", Some("The class visits were used up already, so the Enrollment went on at once.".to_owned()), first, None, None));
        }
        if let Some(why) = on_its_way.filter(|_| now >= until) {
            return Ok(wait_until(run, step, now + 86_400_000, Some(waiting_on("event", &why, None)), state, &why));
        }
        if now >= until {
            let bare = ["a ", "an ", "the "].iter().find_map(|article| what.strip_prefix(article)).unwrap_or(what);
            return Ok(go_on(run, step, "done", Some(format!("No {bare} came in time.")), path_of(step, "timed-out"), None, None));
        }
        let since = match state.get("since").and_then(Value::as_str) {
            Some(since) => since.to_owned(),
            None => iso(database_now(db_of(&run.ctx)?).await?),
        };
        let by = in_words(until, &window_zone(&run.ctx, &run.contact, &run.pinned).await?);
        let mut output = Obj::new();
        output.insert("since".into(), json!(since));
        output.insert("event".into(), json!(kind));
        return Ok(wait_until(run, step, until, Some(waiting_on("event", &format!("Waiting for {what} until {by}."), None)), output, &format!("Waits for {what} until {by}.")));
    }
    let state = if run.check { kept(run, step_id) } else { Obj::new() };
    let zone = window_zone(&run.ctx, &run.contact, &run.pinned).await?;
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
    let cancelled = match &run.appointment {
        Some(AppointmentNow::Cancelled) => true,
        Some(AppointmentNow::On(_) | AppointmentNow::Given) => false,
        None => state.get("cancelled") == Some(&Value::Bool(true)),
    };
    if cancelled {
        let replaces = waiting_at(&run.log, step_id);
        return Ok(Done {
            ended: Some(CANCELLED.to_owned()),
            replaces: replaces.map(|r| r as i64),
            ..plain(None, "done", Some("The appointment was cancelled, so the Enrollment ended.".to_owned()))
        });
    }
    if matches!(run.appointment, Some(AppointmentNow::Given)) {
        return Ok(Done {
            ended: Some(GIVEN.to_owned()),
            replaces: waiting_at(&run.log, step_id).map(|r| r as i64),
            ..plain(None, "done", Some("The appointment is another Contact's now, so the Enrollment ended.".to_owned()))
        });
    }
    if !run.check && waited_for(run, step).await? {
        return Ok(Done { ended: Some(WAITED_FOR.to_owned()), ..plain(None, "done", Some("Another Enrollment already waits for this appointment here, so this one ended and what follows is done once.".to_owned())) });
    }
    if let Some(field) = until_spec.and_then(|u| u.get("field")).filter(|field| day_in(run, field, &zone).is_none()) {
        return Ok(Done {
            ended: Some(NO_DATE.to_owned()),
            replaces: waiting_at(&run.log, step_id).map(|r| r as i64),
            ..plain(None, "done", Some(no_date_words(&run.ctx, &run.row, s(field, "name").unwrap_or("")).await?))
        });
    }
    let start = tied.and_then(|_| fact_start(&run.facts));
    let moved = match start {
        Some(start) => tied_offset(step, start, &appointment_zone(run).await?).map(|offset| start + offset),
        None => None,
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
        Ok(None) => return Ok(go_on(run, step, "skipped", Some("The wait names no time to wait for. The Enrollment went on.".to_owned()), first, None, None)),
        Err(none) => return Ok(go_on(run, step, "skipped", Some(format!("{none} The Enrollment went on.")), first, None, None)),
    };
    if until <= now + 1_000 {
        if let Some(start) = start
            && until < start
            && start <= now
        {
            return Ok(go_on(run, step, "skipped", Some(format!("The appointment had already started ({}), so the wait before it was skipped.", in_words(start, &zone))), first, None, None));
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
        return Ok(go_on(run, step, "done", Some(reason), first, None, None));
    }
    let words = in_words(until, &zone);
    Ok(wait_until(run, step, until, Some(waiting_on("wait", &format!("Waiting until {words}."), None)), Obj::new(), &format!("Waits until {words}.")))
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
                let reason = format!("Waiting for its batch ({pace}), let on {}.", in_words(at, &window_zone(&run.ctx, &run.contact, &run.pinned).await?));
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
    let reason = format!("Waiting for its batch ({pace}), let on {}.", in_words(at, &window_zone(&run.ctx, &run.contact, &run.pinned).await?));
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

fn takes_numbers(choices: &[String]) -> bool {
    let mut own = std::collections::HashSet::new();
    let number = |choice: &str| choice.split_whitespace().next()?.trim_end_matches(['.', ')', ':', ',']).parse::<f64>().ok();
    !choices.iter().all(|choice| number(choice).is_some_and(|n| own.insert(n.to_bits())))
}

pub fn reply_of(channel: Option<&str>, choices: &[String], body: Option<&Value>) -> Option<(usize, String)> {
    let text = as_text(body);
    let mut said: Vec<(usize, usize, String)> = Vec::new();
    for (at, c) in text.char_indices().filter(|(_, c)| c.is_alphanumeric()) {
        match said.last_mut() {
            Some((_, end, word)) if *end == at => {
                word.push(c);
                *end = at + c.len_utf8();
            }
            _ => said.push((at, at + c.len_utf8(), c.to_string())),
        }
    }
    let lower = |text: &str| text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect::<Vec<_>>();
    let words: Vec<String> = said.iter().map(|(_, _, word)| word.to_lowercase()).collect();
    let numbers = channel != Some("live-chat") && takes_numbers(choices);
    let whole = crate::js::js_lower_trim(&text);
    if let Some(at) = choices.iter().position(|choice| !whole.is_empty() && crate::js::js_lower_trim(choice) == whole) {
        return Some((at, String::new()));
    }
    let choices: Vec<Vec<String>> = choices.iter().map(|choice| lower(choice)).collect();
    let set_off = |at: usize| said.get(at + 1).is_none_or(|(next, _, _)| text[said[at].1..*next].contains(|c: char| c == '\n' || !c.is_whitespace()));
    let named = |from: usize| -> Option<(usize, usize)> {
        let rest = words.get(from..)?;
        let numbered = rest.first()?.parse::<usize>().ok().filter(|n| numbers && (1..=choices.len()).contains(n)).map(|n| n - 1);
        if let Some(at) = numbered.filter(|at| !choices[*at].is_empty() && rest[1..].starts_with(&choices[*at])) {
            return Some((at, 1 + choices[at].len()));
        }
        let begins = (0..choices.len()).filter(|at| !choices[*at].is_empty() && rest.starts_with(&choices[*at])).max_by_key(|at| choices[*at].len());
        begins.map(|at| (at, choices[at].len())).or(numbered.filter(|_| set_off(from)).map(|at| (at, 1)))
    };
    let Some((at, len)) = named(0) else {
        let mut meant = (0..choices.len()).filter(|at| !words.is_empty() && choices[*at].starts_with(&words));
        return meant.next().filter(|_| meant.next().is_none()).map(|at| (at, String::new()));
    };
    let Some((next, _, _)) = said.get(len) else { return Some((at, String::new())) };
    let end = said[len - 1].1;
    let gap = &text[end..*next];
    let digits = |word: &String| word.starts_with(|c: char| c.is_ascii_digit());
    let highest = choices.iter().filter_map(|choice| choice.first()?.parse::<usize>().ok()).max();
    let out_of = gap == "/" && highest.is_some() && words[len].parse::<usize>().ok() == highest;
    let other = |from: usize| named(from).filter(|(other, _)| *other != at);
    let two = other(len).is_some_and(|(_, more)| len + more == words.len())
        || gap.trim().is_empty() && other(len + 1).is_some()
        || !gap.contains(char::is_whitespace) && digits(&words[len - 1]) && digits(&words[len]);
    if two && !out_of {
        return None;
    }
    Some((at, text[end..].trim_start_matches(|c: char| c.is_whitespace() || ".,;:!)-\u{2013}\u{2014}".contains(c)).trim_end().to_owned()))
}

pub fn choices_asked(step: &Value, state: &Obj) -> Vec<String> {
    crate::js::strings(state.get("choices").or_else(|| step.get("choices")))
}

pub async fn interactive(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let now = timed_now();
    let step_id = id_of(step);
    let choices = choices_asked(step, &kept(run, step_id));
    let no_answer = path_of(step, "no-answer");
    let wait_minutes = n(step, "waitMinutes").unwrap_or(f64::NAN);
    let held = run.check && kept(run, step_id).get("window") == Some(&Value::Bool(true));
    if run.check && !held {
        let state = kept(run, step_id);
        let met = state.get("met").filter(|m| m.is_object());
        let index = met.and_then(|m| m.get("index")).and_then(Value::as_f64);
        if let Some(index) = index
            && index >= 0.0
            && index.fract() == 0.0
            && let Some(choice) = choices.get(index as usize)
        {
            let comment = met.and_then(|m| s(m, "comment")).unwrap_or("");
            let added = if comment.is_empty() { String::new() } else { format!(" They added: {comment}") };
            return Ok(go_on(
                run,
                step,
                "done",
                Some(format!("The answer was {choice}.{added}")),
                path_of(step, &choice_path(index as usize)),
                None,
                Some(json!({ "choice": choice, "comment": comment })),
            ));
        }
        let until = state.get("until").and_then(Value::as_str).map_or(now, |u| date_parse(u).unwrap_or(now));
        if now >= until {
            let within = [(1440.0, "days"), (60.0, "hours"), (1.0, "minutes")].into_iter().find(|(size, _)| wait_minutes % size == 0.0);
            let within = within.map_or(json!({}), |(size, unit)| json!({ "amount": wait_minutes / size, "unit": unit }));
            return Ok(go_on(run, step, "done", Some(format!("No answer came within {}.", within_words(&within))), no_answer, None, None));
        }
        let by = in_words(until, &window_zone(&run.ctx, &run.contact, &run.pinned).await?);
        return Ok(wait_until(run, step, until, Some(waiting_on("event", &format!("Waiting for an answer until {by}."), None)), state, &format!("Waits for an answer until {by}.")));
    }
    let row = &run.row;
    let Some(contact_id) = &run.contact_id else {
        return Ok(go_on(run, step, "skipped", Some("There is no Contact to ask.".to_owned()), no_answer, None, None));
    };
    if let Some(shut) = window_shut(&run.ctx, row, run.contact_id.as_deref(), &run.pinned).await? {
        let mut output = Obj::new();
        output.insert("window".into(), json!(true));
        return Ok(wait_until(run, step, date_parse(&shut.until).unwrap_or(now), Some(waiting_on("send-window", &shut.reason, None)), output, &shut.reason));
    }
    let body = render(s(step, "body").unwrap_or(""), &*run.values, false);
    let written = choices;
    let choices: Vec<String> = written.iter().map(|choice| render(choice, &*run.values, false)).collect();
    let blank = |words: &String| js_trim(words).is_empty();
    if run.unproven && (blank(&body) || choices.iter().all(blank)) {
        return Ok(go_on(run, step, "skipped", Some(UNPROVEN.to_owned()), no_answer, None, None));
    }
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
        input.insert("buttons".into(), json!(choices.iter().filter(|c| !run.unproven || !blank(c)).map(|c| json!({ "text": c, "value": c })).collect::<Vec<_>>()));
    } else {
        let mut lines = vec![body.clone()];
        let numbers = takes_numbers(&choices);
        lines.extend(choices.iter().enumerate().map(|(n, c)| if numbers { format!("{} {c}", n + 1) } else { c.clone() }));
        input.insert("body".into(), json!(lines.join("\n")));
        input.insert("replies".into(), json!(true));
    }
    if let Some(id) = channel_account_id.filter(truthy) {
        input.insert("channelAccountId".into(), id);
    }
    if let Some(id) = step.get("fallbackTemplateId").filter(|id| truthy(id)) {
        let filled = step["variables"].as_object().into_iter().flatten().map(|(name, words)| (name.clone(), json!(fill_blank(words.as_str().unwrap_or(""), render(words.as_str().unwrap_or(""), &*run.values, false))))).collect();
        input.insert("fallbackTemplateId".into(), id.clone());
        input.insert("variables".into(), filled);
    }
    if !run.pinned.type_.is_empty() {
        input.insert("purpose".into(), json!(run.pinned.type_));
    }
    let input = Value::Object(input);
    let message = act(&run.ctx, "conversations.send", answering(input.clone(), &run.facts), step_id, None, None).await?;
    let message_id = message.get("id").and_then(Value::as_str).map(str::to_owned);
    let until = now + (wait_minutes * 60_000.0) as i64;
    let since = iso(database_now(db_of(&run.ctx)?).await?);
    let by = in_words(until, &window_zone(&run.ctx, &run.contact, &run.pinned).await?);
    let mut output = Obj::new();
    output.insert("since".into(), json!(since));
    output.insert("messageId".into(), json!(message_id));
    if choices != written {
        output.insert("choices".into(), json!(choices));
    }
    Ok(Done {
        input,
        message_id,
        ..wait_until(run, step, until, Some(waiting_on("event", &format!("Waiting for an answer until {by}."), None)), output, &format!("Asked; waits for an answer until {by}."))
    })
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

pub async fn goal(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let condition = step.get("condition").cloned().unwrap_or(Value::Null);
    let named = match s(&condition, "tag") {
        None => None,
        Some(tag) => {
            let place = Place { sub_account_id: run.row.sub_account_id.clone(), account_id: run.row.account_id.clone() };
            let called = tags_called(db_of(&run.ctx)?, &place, &[tag.to_owned()]).await?;
            Some(called.into_values().next().map_or_else(|| tag.to_owned(), |t| t.name))
        }
    };
    let tag = named.as_deref();
    let met = tag.is_some_and(|t| has_tag(run, t));
    let step_id = id_of(step);
    if met || (run.check && kept(run, step_id).contains_key("met")) {
        return Ok(go_on(run, step, "done", Some("The goal is met.".to_owned()), None, None, None));
    }
    let what = match tag {
        Some(tag) => format!("the tag {tag}"),
        None => format!("a {}", s(&condition, "event").unwrap_or("goal event")),
    };
    Ok(match s(step, "whenUnmet") {
        Some("continue") => go_on(run, step, "done", Some(format!("The goal ({what}) is not met; the Enrollment went on.")), None, None, None),
        Some("end") => Done {
            engine_branch: Some(HELD.end.to_owned()),
            ended: Some("goal not met".to_owned()),
            replaces: if run.check { Some(waiting_at(&run.log, step_id).map_or(-1, |r| r as i64)) } else { None },
            ..plain(None, "done", Some(format!("The goal ({what}) is not met, so the Enrollment ended.")))
        },
        _ => wait_until(run, step, timed_now() + LONGEST_WAIT_MS, Some(waiting_on("event", &format!("Waiting until the goal is met: {what}."), None)), Obj::new(), &format!("Waits until the goal is met: {what}.")),
    })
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
    if !run.check {
        let approvers = crate::js::strings(step.get("approverIds"));
        let asked = answerers(db, &place, &approvers).await?;
        if asked.is_empty() {
            return Ok(Done { setup: true, stops: Some(true), ..plain(None, "skipped", Some("Nobody this step names, and no Owner or Admin, can answer here, so there is no one to ask.".to_owned())) });
        }
        let request = act(&run.ctx, "workflows.approvals.request", json!({ "enrollmentId": row.id, "stepId": step_id }), step_id, None, None).await?;
        let request_id = as_text(request.get("id"));
        tell_answerers(&run.ctx, &[(request_id.clone(), row)], "userIds").await?;
        let until = timed_now() + (wait_hours * 3_600_000.0) as i64;
        let subject = render(s(step, "subject").unwrap_or(""), &*run.values, false);
        let mut output = Obj::new();
        output.insert("requestId".into(), request.get("id").cloned().unwrap_or(Value::Null));
        return Ok(wait_until(run, step, until, Some(waiting_on("approval", "", Some(&request_id))), output, &format!("Asked for approval: {subject}")));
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
        let by: Vec<String> = s(&request.decided_by, "id").map(str::to_owned).into_iter().collect();
        let by = names_of_users(db, &row.account_id, &by).await?.into_values().next().map(|name| format!(" by {name}")).unwrap_or_default();
        if request.status == "approved" {
            return Ok(go_on(run, step, "done", Some(format!("Approved{by}.")), path_of(step, "approved"), None, Some(Value::Object(approval_out(request)))));
        }
        if request.status == "rejected" {
            let reason = match request.comment.as_deref().filter(|c| !c.is_empty()) {
                Some(comment) => format!("Rejected{by}: {comment}"),
                None => format!("Rejected{by}."),
            };
            return Ok(go_on(run, step, "done", Some(reason), path_of(step, "rejected"), None, Some(Value::Object(approval_out(request)))));
        }
        if request.status == "waiting" && timed_now() < until {
            let subject = render(s(step, "subject").unwrap_or(""), &*run.values, false);
            let mut output = Obj::new();
            output.insert("requestId".into(), json!(request.id));
            return Ok(wait_until(
                run,
                step,
                until,
                Some(waiting_on("approval", "", Some(&request.id))),
                output,
                &format!("Asked for approval: {subject}"),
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
    Ok(go_on(run, step, "done", Some(format!("Nobody answered within {} hours.", num(wait_hours))), path_of(step, "no-answer"), None, Some(output)))
}

async fn post_approval(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let step_id = id_of(step);
    let wait_hours = n(step, "waitHours").unwrap_or(f64::NAN);
    if !run.check {
        let Some(post_id) = run.facts.get("postId").and_then(Value::as_str).map(str::to_owned) else {
            return Ok(Done { refused: true, stops: Some(true), ..plain(None, "skipped", Some("This run has no social post to approve: its trigger is not a social post trigger.".to_owned())) });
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
        return Ok(go_on(run, step, "done", Some("The post was approved.".to_owned()), path_of(step, "approved"), None, Some(out("approved"))));
    }
    if decision == Some("rejected") {
        let comment = decided.as_ref().and_then(|d| d.get("comment")).and_then(Value::as_str).filter(|c| !c.is_empty());
        let reason = match comment {
            Some(comment) => format!("The post was rejected: {comment}"),
            None => "The post was rejected.".to_owned(),
        };
        return Ok(go_on(run, step, "done", Some(reason), path_of(step, "rejected"), None, Some(out("rejected"))));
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
    Ok(go_on(run, step, "done", Some(format!("Nobody decided on the post within {} hours.", num(wait_hours))), path_of(step, "no-answer"), None, Some(out("waiting"))))
}

async fn turned_away(run: &StepRun, workflow_id: &str, out: &Value) -> Result<String, Error> {
    let found = db_of(&run.ctx)?.query_opt("SELECT name FROM workflows WHERE account_id = $1 AND id = $2", &[Param::from(&run.row.account_id), Param::from(workflow_id)]).await?;
    let name = found.and_then(|row| row.str("name")).unwrap_or_default();
    let why = out.get("skipped").and_then(Value::as_array).and_then(|skipped| s(skipped.first()?, "reason")).unwrap_or("");
    Ok(format!("Not added to {name}: {}.", if why == ALREADY_ACTIVE { "already in it" } else { why }))
}

pub async fn other_workflows(run: &StepRun, step: &Value, targets: &[(String, String)]) -> Result<Done, Error> {
    let next = s(step, "next");
    let row = &run.row;
    if targets.is_empty() {
        return Ok(plain(next, "skipped", Some(none_linked(&run.ctx, &Place::new(row.sub_account_id.clone(), row.account_id.clone()), step, "act on").await)));
    }
    let ids: Vec<String> = targets.iter().map(|(id, _)| id.clone()).collect();
    let step_id = id_of(step);
    let workflow_ids = crate::js::strings(step.get("workflowIds"));
    if s(step, "action") == Some("add") {
        let mut done: Vec<Value> = Vec::new();
        let mut refused: Vec<String> = Vec::new();
        let (mut fault, mut setup) = (false, false);
        for (n, workflow_id) in workflow_ids.iter().enumerate() {
            match act(&run.ctx, "workflows.enrol", json!({ "workflowId": workflow_id, "recordIds": ids }), &format!("{step_id}.{n}"), None, None).await {
                Ok(out) if out.get("enrolled").and_then(Value::as_array).is_some_and(Vec::is_empty) => refused.push(turned_away(run, workflow_id, &out).await?),
                Ok(out) => done.push(out),
                Err(error) => {
                    let Some(refusal) = Refused::of(&error) else { return Err(error) };
                    refused.push(refusal.message);
                    (fault, setup) = (true, setup || refusal.setup);
                }
            }
        }
        let input = json!({ "workflowIds": workflow_ids, "recordIds": ids });
        if done.is_empty() {
            let joined = refused.join(" ");
            let reason = if joined.is_empty() { "The step names no workflow.".to_owned() } else { joined };
            return Ok(Done { input, setup, refused: fault, ..plain(next, "skipped", Some(reason)) });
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

fn answer_value(answer: Result<FetchAnswer, ReachFailure>) -> Value {
    match answer {
        Ok(answer) => json!({ "status": answer.status, "headers": answer.headers, "body": STANDARD.encode(&answer.body) }),
        Err(failure) => json!({ "failure": failure.into_issue() }),
    }
}

fn answer_of(value: &Value) -> Result<FetchAnswer, NetworkIssue> {
    if let Some(failure) = value.get("failure") {
        return Err(serde_json::from_value(failure.clone()).unwrap_or_else(|e| NetworkIssue::new("Error", e.to_string())));
    }
    Ok(FetchAnswer {
        status: value.get("status").and_then(Value::as_u64).unwrap_or(0) as u16,
        status_text: String::new(),
        headers: value
            .get("headers")
            .and_then(Value::as_array)
            .map(|l| l.iter().filter_map(|h| Some((h.get(0)?.as_str()?.to_owned(), h.get(1)?.as_str()?.to_owned()))).collect())
            .unwrap_or_default(),
        body: value.get("body").and_then(Value::as_str).and_then(|b| STANDARD.decode(b).ok()).unwrap_or_default(),
    })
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

pub struct WebhookRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

pub fn handed_on<'a>(values: StepValues<'a>) -> impl Fn(&str, Option<&MergeSpot>) -> Option<Value> + 'a {
    move |name, spot| {
        let plain = !custom_value_field(name) && !contact_phone_field(name);
        values(name, spot.map(|s| MergeSpot { as_data: s.as_data || plain, ..*s }).as_ref())
    }
}

pub fn webhook_request(step: &Value, values: StepValues) -> WebhookRequest {
    let values: StepValues = &handed_on(values);
    let body = step.get("body").map(|b| stringify(&render_deep(b, values)));
    let mut headers: Vec<(String, String)> = step
        .get("headers")
        .and_then(Value::as_object)
        .map(|h| h.iter().map(|(name, value)| (name.to_lowercase(), render(value.as_str().unwrap_or(""), values, true))).collect())
        .unwrap_or_default();
    if body.is_some() && !headers.iter().any(|(name, _)| name == "content-type") {
        headers.push(("content-type".to_owned(), "application/json".to_owned()));
    }
    WebhookRequest { method: s(step, "method").unwrap_or("").to_owned(), url: render(s(step, "url").unwrap_or(""), values, false), headers, body }
}

pub async fn webhook(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let step_id = id_of(step);
    let state = if run.check { kept(run, step_id) } else { Obj::new() };
    let tries = state.get("tries").and_then(Value::as_f64).unwrap_or(0.0) + 1.0;
    let event_id = state.get("eventId").and_then(Value::as_str).map_or_else(new_id, str::to_owned);
    let WebhookRequest { method, url, mut headers, body } = webhook_request(step, &*run.values);
    headers.push(("webhook-id".to_owned(), event_id.clone()));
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
    let failed = |reason: String| go_on(run, step, "failed", Some(reason), path_of(step, "failure"), Some(shown.clone()), None);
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
                        let answer = match reach_out_detailed(&reach, request).await {
                            Ok(answer) => answer,
                            failed => return Ok(answer_value(failed)),
                        };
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
                    Ok(answer_value(reach_out_detailed(&reach, request).await))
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
        Ok(value) => answer_of(&value),
        Err(error) => return Refused::of(&error).map(|refused| failed(refused.message)).ok_or(error),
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
        if run.test || run.row.about.as_deref().is_some_and(|about| about.starts_with("tool:")) {
            return failed(reason);
        }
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
        Err(issue) => {
            if issue.name == "Refused" {
                return Ok(failed(issue.message));
            }
            if issue.never_sent() {
                return Ok(again(format!("{host} could not be reached ({}).", issue.message)));
            }
            let what = if issue.timed_out() { "did not answer in time".to_owned() } else { format!("cut the connection ({})", issue.message) };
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
        return Ok(go_on(run, step, "failed", Some(format!("{host} answered {}.", answer.status)), path_of(step, "failure"), Some(shown.clone()), Some(output)));
    }
    Ok(go_on(run, step, "done", None, path_of(step, "success"), Some(shown.clone()), Some(output)))
}

pub async fn comment_reply(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let next = s(step, "next");
    let facts = &run.facts;
    let conversation_id = facts.get("conversationId").and_then(Value::as_str);
    let comment_id = facts.get("commentId").and_then(Value::as_str);
    let (Some(conversation_id), Some(comment_id)) = (conversation_id, comment_id) else {
        return Err(refuse("There is no comment to reply to: the run did not start from a comment.", false));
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
        return Err(refuse("The step has no reply to send.", true));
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
        return Ok(Done { refused: true, input, ..plain(next, "skipped", Some(refused.join(" "))) });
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

pub async fn channel_window(run: &StepRun, step: &Value) -> Result<Done, Error> {
    let contact_id = run.contact_id.clone();
    let channel = s(step, "channel").unwrap_or("");
    let listed = data_of(run.ctx.tools().call("channels.list", json!({ "channel": channel })).await?)?;
    let rules = listed.get("channels").and_then(Value::as_array).and_then(|l| l.first()).cloned();
    let hours = rules.as_ref().and_then(|r| r.get("replyWindowHours")).and_then(Value::as_f64);
    let Some(hours) = hours else {
        return Ok(go_on(run, step, "done", Some(format!("{channel} has no reply window.")), path_of(step, "open"), None, None));
    };
    let Some(contact_id) = contact_id else {
        return Ok(go_on(run, step, "done", Some("There is no Contact whose window to check.".to_owned()), path_of(step, "closed"), None, None));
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
    let listed = data_of(run.ctx.tools().call("conversations.list", json!({ "filter": { "contactId": contact_id }, "limit": 1 })).await?)?;
    let mut replies = Vec::new();
    if let Some(id) = listed["conversations"][0]["id"].as_str() {
        let conversation = data_of(run.ctx.tools().call("conversations.get", json!({ "id": id, "markRead": false })).await?)?;
        replies = conversation["replies"].as_array().cloned().unwrap_or_default();
        replies.retain(|r| s(r, "channel") == Some(channel) && account_id.as_deref().is_none_or(|a| s(r, "channelAccountId") == Some(a)));
    }
    let newest = |key: &str| replies.iter().filter_map(|r| s(r, key).and_then(date_parse)).max();
    let last = newest("wroteAt");
    let input = json!({ "channel": channel, "channelAccountId": account_id, "lastWrote": last.map(iso) });
    let hours_text = num(hours);
    if newest("openUntil").is_some_and(|until| timed_now() <= until) {
        return Ok(go_on(run, step, "done", Some(format!("The {hours_text}-hour window is open.")), path_of(step, "open"), Some(input), None));
    }
    let reason = if last.is_some() {
        format!("The {hours_text}-hour window is closed: the person last wrote more than {hours_text} hours ago.")
    } else {
        format!("The {hours_text}-hour window is closed: the person never wrote.")
    };
    Ok(go_on(run, step, "done", Some(reason), path_of(step, "closed"), Some(input), None))
}
