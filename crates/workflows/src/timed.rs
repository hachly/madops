// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::params;
use madops_base::record::Place;
use madops_base::record::fields::{LoadFields, load_fields};
use madops_base::record::kinds::{kind_spec, standard_values};
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, schedule_event};
use madops_base::shared::phone::{contact_zone, zone_from_home};
use madops_base::shared::wall_clock::{add_days, date_of, instant_at, is_local_date, is_local_time, is_time_zone, weekday_of};
use serde_json::{Map, Value, json};

use crate::js::Obj;
use crate::publishing::enrolled_kind;
use crate::store::Scope;

pub const TIMED_TOOL: &str = "workflows.timed.fire";
pub const TIMED_EVENT: &str = "workflows.timed.due";

pub const TIMED_KINDS: [&str; 4] = ["schedule", "record.date", "task.due", "opportunity.stale"];

pub fn timed_now() -> i64 {
    crate::platform().now()
}

const WEEKDAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
const DAY_MS: i64 = 86_400_000;
const LAST_MS: f64 = 8.64e15;

const TIMED_SHIFT_DAYS: f64 = 36_500.0;

fn time_of(options: &Obj) -> String {
    match options.get("at") {
        Some(Value::String(at)) if is_local_time(at) => at.clone(),
        _ => "09:00".to_owned(),
    }
}

fn zone_or(zone: Option<&str>, fallback: &str) -> String {
    match zone {
        Some(zone) if is_time_zone(zone) => zone.to_owned(),
        _ => fallback.to_owned(),
    }
}

fn own_zone(definition: &Value) -> String {
    definition.get("settings").and_then(|s| s.get("timeZone")).and_then(Value::as_str).unwrap_or("").to_owned()
}

pub fn options_of(trigger: &Value) -> Obj {
    trigger.get("options").and_then(Value::as_object).cloned().unwrap_or_default()
}

fn trigger_kind(trigger: &Value) -> &str {
    trigger.get("kind").and_then(Value::as_str).unwrap_or("")
}

fn trigger_id(trigger: &Value) -> &str {
    trigger.get("id").and_then(Value::as_str).unwrap_or("")
}

pub fn reads_place_zone(definition: &Value) -> bool {
    let own = own_zone(definition);
    !(own != "contact" && own != "sub-account" && is_time_zone(&own))
}

pub fn workflow_zone(definition: &Value, place_zone: Option<&str>) -> String {
    let own = own_zone(definition);
    if own != "contact" && own != "sub-account" && is_time_zone(&own) { own } else { zone_or(place_zone, "UTC") }
}

pub const ZONE_READ: &str = "settings.get";

pub async fn place_zone_of(ctx: &Ctx) -> Result<Option<String>, Error> {
    if ctx.tenant.sub_account_id.is_none() {
        return Ok(None);
    }
    let read = ctx.tools().call(ZONE_READ, json!({ "key": "general.time-zone" })).await?;
    let value = read.answered()?.and_then(|data| data.get("value").cloned());
    Ok(match value {
        Some(Value::String(zone)) if is_time_zone(&zone) => Some(zone),
        _ => None,
    })
}

pub fn once_date(options: &Obj) -> Option<String> {
    match (options.get("every").and_then(Value::as_str), options.get("date")) {
        (Some("once"), Some(Value::String(date))) if is_local_date(date) => Some(date.clone()),
        _ => None,
    }
}

fn js_slice3_lower(value: &Value) -> String {
    let text = madops_base::z::value_string(value);
    let units: Vec<u16> = text.encode_utf16().take(3).collect();
    String::from_utf16_lossy(&units).to_lowercase()
}

pub fn next_scheduled(options: &Obj, zone: &str, after: i64) -> Option<i64> {
    let every = options.get("every").and_then(Value::as_str);
    if let Some(day) = once_date(options) {
        let at = instant_at(&day, &time_of(options), zone);
        return (at > after).then_some(at);
    }
    let days: Vec<String> = match options.get("days") {
        Some(Value::Array(list)) => list.iter().map(js_slice3_lower).collect(),
        _ => Vec::new(),
    };
    let month_day = match options.get("dayOfMonth") {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(1.0),
        _ => 1.0,
    };
    let mut date = date_of(after, zone).into_string();
    for _ in 0..400 {
        let fits = match every {
            Some("daily" | "once") => true,
            Some("weekly") => {
                let weekday = weekday_of(&date).and_then(|w| WEEKDAYS.get(w as usize)).copied().unwrap_or("");
                days.iter().any(|d| d == weekday)
            }
            Some("monthly") => {
                let month_ends = add_days(&date, 1).as_str().ends_with("-01");
                date.get(8..10).and_then(|d| d.parse::<f64>().ok()).is_some_and(|d| d == month_day || (month_ends && d < month_day))
            }
            _ => false,
        };
        if fits {
            let at = instant_at(&date, &time_of(options), zone);
            if at > after {
                return Some(at);
            }
        }
        date = add_days(&date, 1).into_string();
    }
    None
}

fn in_year(value: &str, year: i64) -> String {
    let md = value.get(5..).unwrap_or("");
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let year_text = if year < 0 { format!("-{:0>3}", -year) } else { format!("{year:0>4}") };
    format!("{year_text}-{}", if md == "02-29" && !leap { "02-28" } else { md })
}

pub fn next_dated(value: &str, options: &Obj, zone: &str, after: i64) -> Option<i64> {
    let units: Vec<u16> = value.encode_utf16().take(10).collect();
    let date = String::from_utf16_lossy(&units);
    if !is_local_date(&date) {
        return None;
    }
    let offset = match options.get("offsetDays") {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        _ => 0.0,
    };
    if !(offset.abs() <= TIMED_SHIFT_DAYS) {
        return None;
    }
    let at = |day: &str| -> Option<i64> {
        let moved = add_days(day, offset as i64).into_string();
        is_local_date(&moved).then(|| instant_at(&moved, &time_of(options), zone))
    };
    if options.get("yearly") != Some(&Value::Bool(true)) {
        let once = at(&date);
        return once.filter(|once| *once > after);
    }
    let year: i64 = date_of(after, zone).as_str().get(0..4).and_then(|y| y.parse().ok()).unwrap_or(0);
    for y in (year - 1)..=(year + 2) {
        if let Some(next) = at(&in_year(&date, y)) {
            if next > after {
                return Some(next);
            }
        }
    }
    None
}

pub fn next_due(due_at: &str, options: &Obj, after: i64) -> Option<i64> {
    let due = madops_base::js::date_parse(due_at)?;
    let minutes = match options.get("offsetMinutes") {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        _ => 0.0,
    };
    let at = due as f64 + minutes * 60_000.0;
    (at > after as f64).then_some(at as i64)
}

pub fn timed_key(workflow_id: &str, trigger_id: &str, record_id: Option<&str>) -> String {
    match record_id {
        None => format!("workflows.timed:{workflow_id}:{trigger_id}"),
        Some(record_id) => format!("workflows.timed:{workflow_id}:{trigger_id}:{record_id}"),
    }
}

pub async fn keep_timed_event(db: &Db, key: &str, at: Option<i64>, data: Obj, record_kind: Option<&str>, record_id: Option<&str>) -> Result<(), Error> {
    let Some(at) = at.filter(|at| (*at as f64).abs() <= LAST_MS) else {
        cancel_events(db, key).await?;
        return Ok(());
    };
    let mut data = data;
    data.insert("at".into(), Value::String(iso_ms(at)));
    let input = ScheduledEventInput {
        record_kind: record_kind.map(str::to_owned),
        record_id: record_id.map(str::to_owned),
        data: Some(data),
        now: Some(timed_now()),
        tool: Some(TIMED_TOOL.to_owned()),
        ..ScheduledEventInput::new(key, TIMED_EVENT, at)
    };
    schedule_event(db, &input).await
}

#[derive(Clone, Debug, PartialEq)]
pub struct Dated {
    pub id: String,
    pub value: String,
    pub zone: String,
}

pub async fn dates_of(db: &Db, place: &Place, definition: &Value, trigger: &Value, ids: Option<&[String]>, place_zone: Option<&str>) -> Result<Vec<Dated>, Error> {
    let task = trigger_kind(trigger) == "task.due";
    let kind = &*enrolled_kind(trigger);
    let options = options_of(trigger);
    let field = if task {
        "dueAt".to_owned()
    } else {
        match options.get("field") {
            Some(Value::String(named)) => named.clone(),
            _ => String::new(),
        }
    };
    let wanted: Vec<String> = match ids {
        Some(ids) => ids.to_vec(),
        None => db
            .query("SELECT id FROM records WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND deleted_at IS NULL", params![&place.sub_account_id, &place.account_id, kind])
            .await?
            .iter()
            .map(|r| r.string("id"))
            .collect(),
    };
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let own = workflow_zone(definition, place_zone);
    let by_contact = own_zone(definition) == "contact" && kind == "contact";
    let standard = kind_spec(kind).columns.iter().any(|(k, _)| *k == field);
    let mut out: Vec<Dated> = Vec::new();
    for slice in wanted.chunks(1000) {
        let mut fields: Vec<String> = Vec::new();
        if standard {
            fields.push(field.clone());
        }
        if by_contact {
            fields.push("timeZone".to_owned());
            fields.push("phone".to_owned());
            fields.push("address".to_owned());
        }
        let values = standard_values(db, place, kind, slice, &fields, false).await?;
        let mut custom: HashMap<String, Value> = HashMap::new();
        if !standard {
            let defs = load_fields(db, place, Some(kind), LoadFields::default()).await?;
            let Some(def) = defs.into_iter().find(|d| d.key == field && d.type_ == "date") else { return Ok(Vec::new()) };
            let found = db
                .query(
                    "SELECT s.record_id, s.fields -> $4 AS value FROM record_state s JOIN records r ON r.sub_account_id = s.sub_account_id AND r.account_id = s.account_id AND r.id = s.record_id WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.record_id = ANY ($3::uuid[]) AND r.deleted_at IS NULL",
                    &[Param::from(&place.sub_account_id), Param::from(&place.account_id), Param::array(slice), Param::from(&def.id)],
                )
                .await?;
            for f in &found {
                custom.insert(f.string("record_id"), f.value("value"));
            }
        }
        for id in slice {
            let row = values.get(id.as_str());
            let raw = if standard { row.and_then(|r| r.get(&field)).cloned() } else { custom.get(id).cloned() };
            let value = match raw {
                Some(Value::String(text)) => text,
                _ => continue,
            };
            if value.is_empty() {
                continue;
            }
            let zone = if by_contact {
                let time_zone = row.and_then(|r| r.get("timeZone")).and_then(Value::as_str);
                let phone = row.and_then(|r| r.get("phone")).and_then(Value::as_str);
                contact_zone(time_zone, phone, timed_now()).unwrap_or_else(|| zone_from_home(phone, row.and_then(|r| r.get("address")), &own, timed_now()))
            } else {
                own.clone()
            };
            out.push(Dated { id: id.clone(), value, zone });
        }
    }
    Ok(out)
}

fn next_for(trigger: &Value, dated: &Dated, after: i64) -> Option<i64> {
    let options = options_of(trigger);
    if trigger_kind(trigger) == "task.due" { next_due(&dated.value, &options, after) } else { next_dated(&dated.value, &options, &dated.zone, after) }
}

pub async fn stale_of(db: &Db, place: &Place, trigger: &Value, ids: Option<&[String]>) -> Result<Vec<String>, Error> {
    let wanted: Vec<String> = match ids {
        Some(ids) => ids.to_vec(),
        None => db
            .query("SELECT id FROM records WHERE sub_account_id = $1 AND account_id = $2 AND kind = 'opportunity' AND deleted_at IS NULL", params![&place.sub_account_id, &place.account_id])
            .await?
            .iter()
            .map(|r| r.string("id"))
            .collect(),
    };
    let options = options_of(trigger);
    let mut out: Vec<String> = Vec::new();
    for slice in wanted.chunks(1000) {
        let live: HashSet<String> = db
            .query(
                "SELECT id FROM records WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND deleted_at IS NULL",
                &[Param::from(&place.sub_account_id), Param::from(&place.account_id), Param::array(slice)],
            )
            .await?
            .iter()
            .map(|r| r.string("id"))
            .collect();
        let fields: Vec<String> = ["pipelineId", "stageId", "status"].iter().map(|s| (*s).to_owned()).collect();
        let values = standard_values(db, place, "opportunity", slice, &fields, false).await?;
        for id in slice {
            let Some(v) = values.get(id.as_str()) else { continue };
            let same = |key: &str| v.get(key).is_some() && v.get(key) == options.get(key);
            if live.contains(id) && v.get("status").and_then(Value::as_str) == Some("open") && same("pipelineId") && same("stageId") {
                out.push(id.clone());
            }
        }
    }
    Ok(out)
}

pub fn once_by_date(trigger: &Value) -> bool {
    trigger_kind(trigger) == "record.date" && options_of(trigger).get("yearly") != Some(&Value::Bool(true))
}

fn stale_at(trigger: &Value, from: i64) -> i64 {
    let days = match options_of(trigger).get("days") {
        Some(Value::Number(n)) if n.as_f64().is_some_and(|d| d > 0.0) => n.as_f64().unwrap_or(1.0),
        _ => 1.0,
    };
    from + (days * DAY_MS as f64) as i64
}

fn data_of(workflow_id: &str, trigger_id: &str, record_id: Option<&str>) -> Obj {
    let mut out = Map::new();
    out.insert("workflowId".into(), json!(workflow_id));
    out.insert("triggerId".into(), json!(trigger_id));
    if let Some(record_id) = record_id {
        out.insert("recordId".into(), json!(record_id));
    }
    out
}

pub async fn replan_stale(db: &Db, place: &Place, workflow_id: &str, trigger: &Value, ids: &[String]) -> Result<(), Error> {
    let watched: HashSet<String> = stale_of(db, place, trigger, Some(ids)).await?.into_iter().collect();
    let now = timed_now();
    let tid = trigger_id(trigger);
    for id in ids {
        let at = watched.contains(id).then(|| stale_at(trigger, now));
        keep_timed_event(db, &timed_key(workflow_id, tid, Some(id)), at, data_of(workflow_id, tid, Some(id)), Some("opportunity"), Some(id)).await?;
    }
    Ok(())
}

pub async fn keep_timed(db: &Db, scope: &Scope, workflow_id: &str, definition: Option<&Value>, place_zone: Option<&str>, zone_unread: bool) -> Result<(), Error> {
    let Some(sub) = &scope.sub_account_id else { return Ok(()) };
    cancel_events(db, &format!("workflows.timed:{workflow_id}:%")).await?;
    let Some(definition) = definition else { return Ok(()) };
    let here = Place::new(sub.clone(), scope.account_id.clone());
    let now = timed_now();
    let at_once = zone_unread && reads_place_zone(definition);
    for trigger in crate::definition::triggers_of(definition) {
        let kind = trigger_kind(&trigger);
        let tid = trigger_id(&trigger);
        if kind == "schedule" {
            let at = if at_once { Some(now) } else { next_scheduled(&options_of(&trigger), &workflow_zone(definition, place_zone), now) };
            keep_timed_event(db, &timed_key(workflow_id, tid, None), at, data_of(workflow_id, tid, None), None, None).await?;
        } else if kind == "record.date" || kind == "task.due" {
            for dated in dates_of(db, &here, definition, &trigger, None, place_zone).await? {
                let at = if at_once && kind == "record.date" { Some(now) } else { next_for(&trigger, &dated, now) };
                keep_timed_event(db, &timed_key(workflow_id, tid, Some(&dated.id)), at, data_of(workflow_id, tid, Some(&dated.id)), Some(&enrolled_kind(&trigger)), Some(&dated.id)).await?;
            }
        } else if kind == "opportunity.stale" {
            for id in stale_of(db, &here, &trigger, None).await? {
                keep_timed_event(db, &timed_key(workflow_id, tid, Some(&id)), Some(stale_at(&trigger, now)), data_of(workflow_id, tid, Some(&id)), Some("opportunity"), Some(&id)).await?;
            }
        }
    }
    Ok(())
}

pub async fn replan_in_zone(db: &Db, place: &Place, workflow_id: &str, definition: &Value, place_zone: Option<&str>) -> Result<(), Error> {
    let own = own_zone(definition);
    if own != "contact" && own != "sub-account" && is_time_zone(&own) {
        return Ok(());
    }
    let now = timed_now();
    for trigger in crate::definition::triggers_of(definition) {
        let kind = trigger_kind(&trigger);
        let tid = trigger_id(&trigger);
        if kind == "schedule" {
            let key = timed_key(workflow_id, tid, None);
            if cancel_events(db, &key).await? > 0 {
                keep_timed_event(db, &key, next_scheduled(&options_of(&trigger), &workflow_zone(definition, place_zone), now), data_of(workflow_id, tid, None), None, None).await?;
            }
        } else if kind == "record.date" && (own == "sub-account" || own == "contact") {
            for dated in dates_of(db, place, definition, &trigger, None, place_zone).await? {
                let key = timed_key(workflow_id, tid, Some(&dated.id));
                if cancel_events(db, &key).await? > 0 {
                    keep_timed_event(db, &key, next_for(&trigger, &dated, now), data_of(workflow_id, tid, Some(&dated.id)), Some(&enrolled_kind(&trigger)), Some(&dated.id)).await?;
                }
            }
        }
    }
    Ok(())
}

pub async fn replan_dates(db: &Db, place: &Place, workflow_id: &str, definition: &Value, trigger: &Value, ids: &[String], place_zone: Option<&str>) -> Result<Vec<(Dated, bool)>, Error> {
    let mut dated: HashMap<String, Dated> = dates_of(db, place, definition, trigger, Some(ids), place_zone).await?.into_iter().map(|d| (d.id.clone(), d)).collect();
    let now = timed_now();
    let tid = trigger_id(trigger);
    let mut out = Vec::new();
    for id in ids {
        let one = dated.remove(id);
        let at = one.as_ref().and_then(|d| next_for(trigger, d, now));
        out.extend(one.map(|d| (d, at.is_some())));
        keep_timed_event(db, &timed_key(workflow_id, tid, Some(id)), at, data_of(workflow_id, tid, Some(id)), Some(&enrolled_kind(trigger)), Some(id)).await?;
    }
    Ok(out)
}

pub fn still_at(trigger: &Value, dated: &Dated, at: i64) -> bool {
    next_for(trigger, dated, at - 60_000).is_some_and(|next| (next - at).abs() <= 60_000)
}

pub fn next_after(trigger: &Value, definition: &Value, dated: Option<&Dated>, at: i64, place_zone: Option<&str>) -> Option<i64> {
    let options = options_of(trigger);
    let kind = trigger_kind(trigger);
    if kind == "schedule" {
        if options.get("every").and_then(Value::as_str) == Some("once") {
            return None;
        }
        return next_scheduled(&options, &workflow_zone(definition, place_zone), at + 1_000);
    }
    let dated = dated?;
    if kind == "task.due" || once_by_date(trigger) {
        return None;
    }
    next_dated(&dated.value, &options, &dated.zone, at + DAY_MS)
}
