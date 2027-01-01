// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};

use madops_base::context::{CallResult, Ctx};
use madops_base::db::Param;
use madops_base::error::{Error, ErrorCode};
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::seams::engine::{follow_enrollment, move_enrollments};
use madops_base::shared::local_time::{date_of, is_time_zone};
use madops_base::shared::wall_clock::{add_days, instant_at};
use serde_json::{Map, Value, json};

use crate::definition::steps_of;
use crate::enrollments::{EnrollmentRow, enrollments_here, log_enrollment, log_entry, with_sight, without_kept_answer};
use crate::js::Obj;
use crate::listen::Firing;
use crate::program::{Pinned, PinnedOf, check_id};
use crate::running::{branch_of, facts_of, start_beside};
use crate::store::{db_of, readable};
use crate::timed::{Dated, timed_now};
use crate::tools::acting::{Done, plain};
use crate::tools::plans::{Plan, contact_of_run};
use crate::tools::running::{DECIDES, pinned_of};
use crate::tools::steps::{StepRun, no_date_words, path_of, waiting_at, window_zone};
use crate::tools::windows::in_words;
use madops_base::json::str_of as s;

pub const CANCELLED: &str = "appointment cancelled";
pub const GIVEN: &str = "appointment given to another Contact";
pub const POSTPONED: &str = "date changed, starts again at its new time";
pub const NO_DATE: &str = "no date to wait for";
pub const WAITED_FOR: &str = "already waiting for this appointment in another Enrollment";

const LINE: &str = "appointment";

const DATE_LINE: &str = "date";

const ONCE: [&str; 14] = [
    "affiliate", "app-action", "badge", "book-appointment", "charge", "code", "copy-contact", "invoice", "log-call", "opportunity", "review-request", "tool", "webhook", "workflow",
];

pub const STANDING: [&str; 2] = ["wait", "goal"];

pub fn under_way(row: &EnrollmentRow, step: &Value) -> bool {
    !STANDING.contains(&s(step, "kind").unwrap_or("")) && !matches!(s(&row.waiting_on, "kind"), Some("send-window" | "problem"))
}

#[derive(Clone, Debug)]
pub struct Visit {
    date: Option<String>,
    pub start: i64,
    pub zone: String,
    end: Value,
    gone: bool,
}

#[derive(Clone, Debug)]
pub enum AppointmentNow {
    Cancelled,
    Given,
    On(Visit),
}

struct Appointment {
    contact_id: Option<String>,
    repeats: bool,
    zone: Option<String>,
    visits: Vec<Visit>,
}

fn fact<'a>(facts: &'a Obj, key: &str) -> Option<&'a str> {
    facts.get(key).and_then(Value::as_str).filter(|v| !v.is_empty())
}

pub fn fact_start(facts: &Obj) -> Option<i64> {
    let start = [facts.get("start"), facts.get("startTime"), facts.get("startsAt")].into_iter().flatten().find(|v| !v.is_null());
    start.and_then(Value::as_str).and_then(date_parse)
}

pub fn tied_minutes(step: &Value) -> Option<f64> {
    if s(step, "kind") != Some("wait") || step.get("disabled").is_some_and(madops_base::js::truthy) {
        return None;
    }
    let tied = step.get("until")?.get("appointment").filter(|a| !a.is_null())?;
    Some(tied.get("offsetMinutes").and_then(Value::as_f64).unwrap_or(0.0))
}

pub fn tied_offset(step: &Value, start: i64, zone: &str) -> Option<i64> {
    let minutes = tied_minutes(step)?;
    let Some(time) = s(step.get("until")?, "time").filter(|_| minutes % 1440.0 == 0.0) else { return Some((minutes * 60_000.0) as i64) };
    Some(instant_at(&add_days(&date_of(start, zone), (minutes / 1440.0) as i64), time, zone) - start)
}

fn first_wait(definition: &Value, log: &[Value]) -> Option<String> {
    let tied: HashSet<String> = steps_of(definition).iter().filter(|step| tied_minutes(step).is_some()).filter_map(|step| s(step, "id")).map(str::to_owned).collect();
    log.iter().filter_map(|entry| s(entry, "stepId")).find(|id| tied.contains(*id)).map(str::to_owned)
}

pub fn looks(definition: &Value, step: &Value, log: &[Value]) -> bool {
    tied_minutes(step).is_some() || (acts(step) && first_wait(definition, log).is_some())
}

fn acts(step: &Value) -> bool {
    let kind = s(step, "kind").unwrap_or("");
    kind != "wait" && !DECIDES.contains(&kind)
}

pub fn known_since(log: &[Value]) -> Option<i64> {
    let mut start = None;
    let mut since = log.first().and_then(|entry| s(entry, "at"));
    for (n, entry) in log.iter().enumerate().filter(|(_, entry)| entry.get("stepId").is_some_and(Value::is_null)) {
        let now = fact_start(&facts_of(&log[..=n]));
        if start.is_some() && now != start {
            since = s(entry, "at");
        }
        start = now;
    }
    since.and_then(date_parse)
}

async fn read(ctx: &Ctx, facts: &Obj) -> Result<Option<Appointment>, Error> {
    let Some(id) = fact(facts, "bookingId") else { return Ok(None) };
    let booking = match ctx.tools().call("calendars.bookings.get", json!({ "id": id })).await? {
        CallResult::Ok { data, .. } => data,
        CallResult::Err(error) => {
            return Ok((error.code == ErrorCode::NotFound).then(|| Appointment { contact_id: None, repeats: false, zone: None, visits: Vec::new() }));
        }
    };
    let cancelled = s(&booking, "status") == Some("cancelled");
    let zone = s(&booking, "timeZone").filter(|z| is_time_zone(z)).map(str::to_owned);
    let visit = |one: &Value| {
        Some(Visit {
            date: s(one, "originalDate").map(str::to_owned),
            start: s(one, "start").and_then(date_parse)?,
            zone: zone.clone().unwrap_or_else(|| "UTC".to_owned()),
            end: one.get("end").cloned().unwrap_or(Value::Null),
            gone: cancelled || s(one, "state") == Some("cancelled") || s(one, "status") == Some("cancelled"),
        })
    };
    let dates = booking.get("occurrences").and_then(Value::as_array).filter(|dates| !dates.is_empty());
    let visits = match dates {
        Some(dates) => dates.iter().filter_map(visit).collect(),
        None => visit(&booking).into_iter().collect(),
    };
    Ok(Some(Appointment { contact_id: s(&booking, "contactId").map(str::to_owned), repeats: dates.is_some(), zone, visits }))
}

impl Appointment {
    fn own(&self, facts: &Obj) -> Option<&Visit> {
        if let Some(date) = fact(facts, "occurrenceDate") {
            return self.visits.iter().find(|v| v.date.as_deref() == Some(date) || !self.repeats);
        }
        if !self.repeats {
            return self.visits.first();
        }
        let from = fact_start(facts)?;
        let day = self.zone.as_ref().map(|zone| date_of(from, zone).into_string());
        self.visits.iter().find(|v| day.is_some() && v.date == day).or_else(|| self.visits.iter().find(|v| !v.gone && v.start >= from))
    }

    fn now(&self, facts: &Obj, record_id: &str) -> Option<AppointmentNow> {
        if self.contact_id.as_deref().is_some_and(|contact| contact != record_id) || (self.repeats && fact(facts, "occurrenceDate").is_none() && fact_start(facts).is_none()) {
            return None;
        }
        Some(self.own(facts).filter(|v| !v.gone).map_or(AppointmentNow::Cancelled, |v| AppointmentNow::On(v.clone())))
    }
}

fn line(ctx: &Ctx, reason: &str, input: Value) -> Obj {
    let mut extra = Obj::new();
    extra.insert("input".into(), input);
    log_entry(ctx.now(), None, LINE, Some(reason), extra).as_object().cloned().unwrap_or_default()
}

async fn zone_of(ctx: &Ctx, row: &EnrollmentRow, pinned: &Pinned) -> Result<String, Error> {
    let contact = match ctx.tools().call("contacts.get", json!({ "id": row.record_id })).await? {
        CallResult::Ok { data: Value::Object(contact), .. } => contact,
        _ => Obj::new(),
    };
    window_zone(ctx, &contact, pinned).await
}

fn leave(log: &mut [Value], row: &EnrollmentRow, reason: &str) {
    if let Some(at) = row.current_step_id.as_deref().and_then(|current| waiting_at(log, current)) {
        let mut left = without_kept_answer(&log[at]).as_object().cloned().unwrap_or_default();
        left.insert("outcome".into(), json!("skipped"));
        left.insert("reason".into(), json!(reason));
        log[at] = Value::Object(left);
    }
}

struct Taken {
    log: Vec<Value>,
    to: Option<String>,
}

async fn take_in(ctx: &Ctx, row: &EnrollmentRow, log: &[Value], pinned: &Pinned, visit: &Visit) -> Result<Option<Taken>, Error> {
    let facts = facts_of(log);
    let was = fact_start(&facts);
    let moved = was != Some(visit.start);
    if !moved && row.status != "ended" {
        return Ok(None);
    }
    let to = first_wait(&pinned.definition, log);
    let zone = zone_of(ctx, row, pinned).await?;
    let now = in_words(visit.start, &zone);
    let reason = match was {
        Some(was) if moved => format!("The appointment moved from {} to {now}.", in_words(was, &zone)),
        Some(_) => format!("The appointment is on again: {now}."),
        None => format!("The appointment is {now}."),
    };
    let mut log = log.to_vec();
    if to.is_some() {
        leave(&mut log, row, "The appointment moved, so the Enrollment left this step.");
    }
    let mut heard = json!({ "start": iso_ms(visit.start), "end": visit.end, "previousStart": was.map(iso_ms) });
    if let Some(date) = visit.date.as_ref().filter(|_| moved && to.is_some()) {
        heard["occurrenceDate"] = json!(date);
    }
    let mut entry = line(ctx, &reason, heard);
    if to.is_some() {
        entry.insert("back".into(), json!(true));
    }
    log.push(Value::Object(entry));
    Ok(Some(Taken { log, to }))
}

fn about_date(booking_id: &str, visit: &Visit, row: &EnrollmentRow) -> Option<String> {
    Some(format!("{booking_id}:{}{}", visit.date.as_deref()?, branch_of(row.about.as_deref())))
}

pub const EACH_DATE: &str = "eachDate";

async fn share_dates(ctx: &Ctx, row: &EnrollmentRow, log: &[Value], pinned: &Pinned, step: &Value, series: &Appointment) -> Result<Option<Vec<Value>>, Error> {
    let facts = facts_of(log);
    let (Some(booking_id), Some(own)) = (fact(&facts, "bookingId"), series.own(&facts)) else { return Ok(None) };
    let now = timed_now();
    let shares = log.first().is_some_and(|started| started.get(EACH_DATE) == Some(&Value::Bool(true)));
    let ahead: Vec<(String, &Visit)> = series
        .visits
        .iter()
        .filter(|v| shares && v.date != own.date && v.start.max(v.start + tied_offset(step, v.start, &v.zone).unwrap_or(0)) > now)
        .filter_map(|v| Some((about_date(booking_id, v, row)?, v)))
        .collect();
    let mine = about_date(booking_id, own, row);
    let abouts: Vec<String> = ahead.iter().map(|(about, _)| about.clone()).chain(mine.clone()).collect();
    let there: HashSet<String> = db_of(ctx)?
        .query(
            "SELECT about FROM workflow_enrollments WHERE account_id = $1 AND sub_account_id = $2 AND workflow_id = $3 AND record_id = $4 AND status = 'active' AND NOT test AND deleted_at IS NULL AND about = ANY ($5::text[])",
            &[Param::from(&row.account_id), Param::from(&row.sub_account_id), Param::from(&row.workflow_id), Param::from(row.record_id.clone()), Param::array(&abouts)],
        )
        .await?
        .iter()
        .map(|r| r.string("about"))
        .collect();
    let zone = zone_of(ctx, row, pinned).await?;
    let of = |v: &Visit| json!({ "occurrenceDate": v.date, "start": iso_ms(v.start), "end": v.end });
    let given: Vec<Value> = log.iter().filter(|e| e.get("stepId").is_some_and(Value::is_string) && e.get("output").is_some_and(|o| !o.is_null())).map(|e| json!({ "stepId": e.get("stepId"), "output": e.get("output"), "visitorData": e.get("visitorData") })).collect();
    let mut runs: Vec<(String, Vec<Value>)> = Vec::new();
    for (about, visit) in ahead.into_iter().filter(|(about, _)| !there.contains(about)) {
        let mut own_facts = facts.clone();
        own_facts.extend(of(visit).as_object().cloned().unwrap_or_default());
        let mut started = log.first().and_then(Value::as_object).cloned().unwrap_or_default();
        started.insert("input".into(), Value::Object(own_facts));
        let mut said = line(ctx, &format!("This Enrollment is for {}, one date of an appointment that repeats. The steps before this were done once, for all of them.", in_words(visit.start, &zone)), Value::Null);
        said.insert("output".into(), json!(given));
        runs.push((about, vec![Value::Object(started), Value::Object(said)]));
    }
    start_beside(ctx, row, s(step, "id").unwrap_or(""), runs).await?;
    if let Some(mine) = mine.filter(|mine| !there.contains(mine)) {
        db_of(ctx)?
            .query("UPDATE workflow_enrollments SET about = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&row.id), Param::from(mine)])
            .await?;
    }
    let mut log = log.to_vec();
    let others = if shares { "; each later date has its own" } else { " only" };
    log.push(Value::Object(line(ctx, &format!("This appointment repeats. This Enrollment goes on for {}{others}.", in_words(own.start, &zone)), of(own))));
    Ok(Some(log))
}

async fn given_away(ctx: &Ctx, row: &EnrollmentRow, facts: &Obj, appointment: &Appointment, record_id: &str) -> Result<bool, Error> {
    let Some(to) = appointment.contact_id.as_deref().filter(|to| *to != record_id) else { return Ok(false) };
    if !fact(facts, "bookingId").is_some_and(|id| row.about.as_deref().is_some_and(|about| about.starts_with(id))) {
        return Ok(false);
    }
    for id in [record_id, to] {
        let CallResult::Ok { data, .. } = ctx.tools().call("contacts.get", json!({ "id": id })).await? else { return Ok(false) };
        if s(&data, "id") != Some(id) {
            return Ok(false);
        }
    }
    Ok(true)
}

pub enum Look {
    Again(Vec<Value>, Option<String>),
    Over(Vec<Value>, &'static str),
    Now(Option<AppointmentNow>),
}

pub async fn look(ctx: &Ctx, row: &EnrollmentRow, log: &[Value], pinned: &Pinned, step: &Value, checking: bool) -> Result<Look, Error> {
    if !row.test && !(checking && under_way(row, step)) {
        if let Some((log, to)) = owed(ctx, log, pinned) {
            return Ok(Look::Again(log, Some(to)));
        }
        if !checking && postponed(log) {
            let mut log = waits_no_more(log);
            let facts = facts_of(&log);
            let (why, ends) = match fact(&facts, "date") {
                Some(_) => ("The date changed, so the rest waits for the new one.".to_owned(), POSTPONED),
                None => (no_date_words(ctx, row, fact(&facts, "field").unwrap_or("")).await?, NO_DATE),
            };
            log.push(date_entry(ctx, &why, &[(WAITS, json!(true)), ("to", json!(s(step, "id")))]));
            return Ok(Look::Over(log, ends));
        }
    }
    let facts = facts_of(log);
    let (Some("contact"), Some(record_id), true) = (row.record_kind.as_deref(), row.record_id.as_deref(), looks(&pinned.definition, step, log)) else { return Ok(Look::Now(None)) };
    let Some(appointment) = read(ctx, &facts).await? else { return Ok(Look::Now(None)) };
    let now = match appointment.now(&facts, record_id) {
        None if given_away(ctx, row, &facts, &appointment, record_id).await? => Some(AppointmentNow::Given),
        now => now,
    };
    if row.test || now.is_none() || (checking && under_way(row, step)) {
        return Ok(Look::Now(now));
    }
    if appointment.repeats
        && fact(&facts, "occurrenceDate").is_none()
        && tied_minutes(step).is_some()
        && appointment.visits.iter().any(|v| !v.gone)
        && let Some(log) = share_dates(ctx, row, log, pinned, step, &appointment).await?
    {
        return Ok(Look::Again(log, None));
    }
    if let Some(AppointmentNow::On(visit)) = &now
        && let Some(taken) = take_in(ctx, row, log, pinned, visit).await?
    {
        return Ok(Look::Again(taken.log, taken.to));
    }
    Ok(Look::Now(now))
}

pub async fn look_back(ctx: &Ctx, row: &EnrollmentRow, log: &[Value], pinned: &Pinned) -> Result<Option<(Vec<Value>, String)>, Error> {
    if let Some(owed) = owed(ctx, log, pinned).filter(|_| !row.test) {
        return Ok(Some(owed));
    }
    let (Some(record_id), false, Some(_)) = (row.record_id.as_deref(), row.test, first_wait(&pinned.definition, log)) else { return Ok(None) };
    let facts = facts_of(log);
    let Some(AppointmentNow::On(visit)) = read(ctx, &facts).await?.and_then(|appointment| appointment.now(&facts, record_id)) else { return Ok(None) };
    Ok(take_in(ctx, row, log, pinned, &visit).await?.and_then(|taken| Some((taken.log, taken.to?))))
}

pub async fn waited_for(run: &StepRun, step: &Value) -> Result<bool, Error> {
    let row = &run.row;
    let Some(booking_id) = fact(&run.facts, "bookingId").filter(|_| !row.test && tied_minutes(step).is_some()) else { return Ok(false) };
    let db = db_of(&run.ctx)?;
    db.query("SELECT pg_advisory_xact_lock(hashtext($1))", &[Param::from(format!("workflows.wait:{}:{booking_id}", row.workflow_id))]).await?;
    let there = enrollments_here(
        db,
        "e.account_id = $1 AND e.workflow_id = $2 AND e.record_id = $3 AND e.current_step_id = $4 AND e.id <> $5 AND e.status = 'active' AND NOT e.test AND e.log -> 0 -> 'input' ->> 'bookingId' = $6",
        &[Param::from(&row.account_id), Param::from(&row.workflow_id), Param::from(row.record_id.clone()), Param::from(s(step, "id").map(str::to_owned)), Param::from(&row.id), Param::from(booking_id)],
        false,
        None,
    )
    .await?;
    Ok(there.iter().any(|other| fact(&facts_of(&other.log), "occurrenceDate") == fact(&run.facts, "occurrenceDate")))
}

pub fn done_before(run: &StepRun, step: &Value) -> Option<Done> {
    if !acts(step) {
        return None;
    }
    let id = s(step, "id")?;
    let back = run.log.iter().rposition(|entry| entry.get("back") == Some(&Value::Bool(true)))?;
    if run.log[back..].iter().any(|entry| s(entry, "stepId") == Some(id)) {
        return None;
    }
    let once = ONCE.contains(&s(step, "kind")?);
    let when = |facts: &Obj| (fact_start(facts), fact(facts, "date").map(str::to_owned));
    let now = when(&run.facts);
    let counts = |before: &[Value]| when(&facts_of(before)) == now && date_line(before).is_none_or(|line| line.get("back").is_some());
    let done = run.log[..back].iter().enumerate().rev().find(|(n, entry)| {
        s(entry, "stepId") == Some(id) && matches!(s(entry, "outcome"), Some("done" | "branched")) && (once || counts(&run.log[..=*n]))
    });
    let (_, done) = done?;
    let branch = s(done, "branch");
    let next = match branch.and_then(|b| path_of(step, b)) {
        Some(path) => s(path, "next"),
        None => s(step, "next"),
    };
    Some(Done { branch: branch.map(str::to_owned), output: done.get("output").cloned().unwrap_or(Value::Null), ..plain(next, "skipped", Some("This was already done, so it was not done again.".to_owned())) })
}

pub fn while_due(run: &StepRun, step: &Value, mut plan: Plan) -> Plan {
    let steps = steps_of(&run.pinned.definition);
    let tied = |entry: &Value, visit: &Visit| steps.iter().find(|w| s(w, "id") == s(entry, "stepId")).and_then(|w| tied_offset(w, visit.start, &visit.zone));
    if let (Some("send"), Some(AppointmentNow::On(visit)), Plan::Calls { calls, .. }) = (s(step, "kind"), &run.appointment, &mut plan)
        && run.log.iter().rev().find_map(|entry| tied(entry, visit)).is_some_and(|offset| offset < 0)
        && !run.test
    {
        let mut asked = json!({ "bookingId": run.facts.get("bookingId"), "start": iso_ms(visit.start) });
        if let Some(date) = &visit.date {
            asked["originalDate"] = json!(date);
        }
        if let Some(contact_id) = contact_of_run(&run.row.record_kind, &run.row.record_id) {
            asked["contactId"] = json!(contact_id);
        }
        for call in calls.iter_mut().filter(|call| call.tool == "conversations.send") {
            call.input["stillDue"] = json!({ "tool": "calendars.reminders.due", "input": asked });
        }
    }
    plan
}

pub async fn follow_appointments(ctx: &Ctx, firings: &[Firing], pinned_of: &PinnedOf) -> Result<Vec<String>, Error> {
    let db = db_of(ctx)?;
    let mut followed = Vec::new();
    for firing in firings.iter().filter(|f| ["appointment.rescheduled", "appointment.cancelled", "appointment.status-changed"].contains(&f.kind.as_str())) {
        let (Some(booking_id), Some(contact_id)) = (fact(&firing.facts, "bookingId"), &firing.record_id) else { continue };
        let rows = enrollments_here(
            db,
            "e.account_id = $1 AND e.record_id = $2 AND NOT e.test AND e.log -> 0 -> 'input' ->> 'bookingId' = $3
              AND ($4::text IS NULL OR coalesce(e.log -> 0 -> 'input' ->> 'occurrenceDate', $4) = $4)
              AND (e.status = 'active' OR (w.status = 'published' AND w.deleted_at IS NULL AND (e.status = 'finished' OR e.end_reason = $5)))
            ORDER BY e.started_at DESC, e.id DESC",
            &[Param::from(&ctx.tenant.account_id), Param::from(contact_id), Param::from(booking_id), Param::from(fact(&firing.facts, "occurrenceDate").map(str::to_owned)), Param::from(CANCELLED)],
            false,
            None,
        )
        .await?;
        if rows.is_empty() {
            continue;
        }
        let Some(appointment) = read(ctx, &firing.facts).await? else { continue };
        let mut newest: HashMap<(String, Option<String>, String), String> = HashMap::new();
        for seen in rows {
            let Some(pinned) = readable(pinned_of(seen.clone()).await)? else { continue };
            if !steps_of(&pinned.definition).iter().any(|step| tied_minutes(step).is_some()) {
                continue;
            }
            let Some(row) = enrollments_here(db, "e.account_id = $1 AND e.id = $2 FOR UPDATE OF e", &[Param::from(&ctx.tenant.account_id), Param::from(&seen.id)], false, None).await?.into_iter().next() else { continue };
            let facts = facts_of(&row.log);
            let about = (row.workflow_id.clone(), fact(&facts, "occurrenceDate").map(str::to_owned), branch_of(row.about.as_deref()).to_owned());
            let latest = *newest.entry(about).or_insert_with(|| row.id.clone()) == row.id;
            if row.status != "active" && !latest {
                continue;
            }
            if match appointment.now(&facts, contact_id) {
                None => false,
                Some(AppointmentNow::Cancelled | AppointmentNow::Given) => stop_waiting(ctx, &row, &pinned).await?,
                Some(AppointmentNow::On(visit)) => follow(ctx, &row, &pinned, &visit).await?,
            } {
                followed.push(row.id.clone());
            }
        }
    }
    Ok(followed)
}

async fn stop_waiting(ctx: &Ctx, row: &EnrollmentRow, pinned: &Pinned) -> Result<bool, Error> {
    let steps = steps_of(&pinned.definition);
    let waiting = steps.iter().find(|step| s(step, "id") == row.current_step_id.as_deref() && tied_minutes(step).is_some()).and_then(|step| s(step, "id"));
    let Some((step_id, at)) = waiting.filter(|_| row.status == "active").and_then(|id| Some((id, waiting_at(&row.log, id)?))) else { return Ok(false) };
    let mut log = row.log.clone();
    let mut entry = log[at].as_object().cloned().unwrap_or_default();
    let mut state = entry.get("output").and_then(Value::as_object).cloned().unwrap_or_else(Map::new);
    state.insert("cancelled".into(), json!(true));
    entry.insert("output".into(), Value::Object(state));
    log[at] = Value::Object(entry);
    keep_log(ctx, row, log).await?;
    Ok(!move_enrollments(db_of(ctx)?, std::slice::from_ref(&row.id), &check_id(step_id), ctx.tenant.caused_at.as_deref()).await?.is_empty())
}

async fn follow(ctx: &Ctx, row: &EnrollmentRow, pinned: &Pinned, visit: &Visit) -> Result<bool, Error> {
    let Some(Taken { log, to }) = take_in(ctx, row, &row.log, pinned, visit).await? else { return Ok(false) };
    match to {
        Some(to) => go_back(ctx, row, pinned, log, &to).await,
        None if row.status == "active" => keep_log(ctx, row, log).await.map(|()| false),
        None => Ok(false),
    }
}

async fn keep_log(ctx: &Ctx, row: &EnrollmentRow, log: Vec<Value>) -> Result<(), Error> {
    let at = [Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&row.id), Param::json(&Value::Array(log))];
    db_of(ctx)?.query("UPDATE workflow_enrollments SET log = $4, row_version = row_version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &at).await?;
    Ok(())
}

pub async fn go_back(ctx: &Ctx, row: &EnrollmentRow, pinned: &Pinned, log: Vec<Value>, to: &str) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    let ids = std::slice::from_ref(&row.id);
    let caused_at = ctx.tenant.caused_at.as_deref();
    let went = if row.status == "active" {
        let steps = steps_of(&pinned.definition);
        let at = steps.iter().find(|step| s(step, "id") == row.current_step_id.as_deref()).and_then(|step| s(step, "kind"));
        if !at.is_some_and(|kind| STANDING.contains(&kind)) {
            return Ok(false);
        }
        move_enrollments(db, ids, to, caused_at).await?
    } else {
        follow_enrollment(db, &row.id, ids, to, caused_at).await?
    };
    if went.is_empty() {
        return Ok(false);
    }
    let values = [Param::from(&row.sub_account_id), Param::from(&row.account_id), Param::from(&row.id), Param::json(&Value::Array(log)), Param::from(to)];
    db.query(
        "UPDATE workflow_enrollments SET log = $4, current_step_id = $5, waiting_on = NULL, status = 'active', ended_at = NULL, end_reason = NULL, ended_by = NULL, row_version = row_version + 1
          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &values,
    )
    .await?;
    if let Some(after) = enrollments_here(db, "e.account_id = $1 AND e.id = $2", &[Param::from(&row.account_id), Param::from(&row.id)], false, None).await?.first() {
        log_enrollment(ctx, Some(row), after);
    }
    Ok(true)
}

async fn run_by(ctx: &Ctx, workflow_id: &str, trigger: &Value, record_id: &str) -> Result<Option<EnrollmentRow>, Error> {
    let found = enrollments_here(
        db_of(ctx)?,
        "e.account_id = $1 AND e.workflow_id = $2 AND e.record_id = $3 AND NOT e.test AND e.started_by ->> 'triggerId' = $4 ORDER BY e.started_at DESC, e.id DESC LIMIT 1 FOR UPDATE OF e",
        &[Param::from(&ctx.tenant.account_id), Param::from(workflow_id), Param::from(record_id), Param::from(s(trigger, "id").map(str::to_owned))],
        false,
        None,
    )
    .await?;
    Ok(found.into_iter().next().filter(|run| run.status != "ended" || matches!(run.end_reason.as_deref(), Some(POSTPONED | NO_DATE))))
}

pub const WAITS: &str = "waits";

fn date_line(log: &[Value]) -> Option<&Value> {
    log.iter().rfind(|entry| s(entry, "outcome") == Some(DATE_LINE))
}

fn date_entry(ctx: &Ctx, reason: &str, more: &[(&str, Value)]) -> Value {
    let mut line = log_entry(ctx.now(), None, DATE_LINE, Some(reason), Obj::new());
    for (key, value) in more {
        line[*key] = value.clone();
    }
    line
}

pub fn postponed(log: &[Value]) -> bool {
    log.iter().any(|entry| entry.get(WAITS).is_some())
}

fn waits_no_more(log: &[Value]) -> Vec<Value> {
    let mut log = log.to_vec();
    for line in log.iter_mut().filter_map(Value::as_object_mut) {
        line.shift_remove(WAITS);
    }
    log
}

fn owed(ctx: &Ctx, log: &[Value], pinned: &Pinned) -> Option<(Vec<Value>, String)> {
    let to = date_line(log).filter(|line| line.get(WAITS).is_none()).and_then(|line| s(line, "to"))?;
    let to = steps_of(&pinned.definition).iter().find_map(|step| s(step, "id").filter(|id| *id == to))?.to_owned();
    let mut log = log.to_vec();
    log.push(date_entry(ctx, "The date had changed, so the Enrollment went back.", &[("back", json!(true))]));
    Some((log, to))
}

fn day_of(date: &str) -> &str {
    date.get(..10).unwrap_or(date)
}

fn wait_ahead(definition: &Value, log: &[Value], field: &str, dated: &Dated) -> Option<String> {
    let plain = |name: &str| name.strip_prefix("fields.").unwrap_or(name).to_owned();
    let steps = steps_of(definition);
    log.iter().filter_map(|entry| s(entry, "stepId")).find_map(|id| {
        let step = steps.iter().find(|step| s(step, "id") == Some(id) && s(step, "kind") == Some("wait") && !step.get("disabled").is_some_and(madops_base::js::truthy))?;
        let until = step.get("until")?;
        let waits = until.get("field")?;
        let day = add_days(day_of(&dated.value), waits.get("offsetDays").and_then(Value::as_i64).unwrap_or(0));
        (plain(s(waits, "name")?) == plain(field) && instant_at(&day, s(until, "time").unwrap_or("09:00"), &dated.zone) > timed_now()).then(|| id.to_owned())
    })
}

pub async fn date_changed(ctx: &Ctx, workflow_id: &str, trigger: &Value, dated: &Dated, comes_again: bool) -> Result<(), Error> {
    let Some(row) = run_by(ctx, workflow_id, trigger, &dated.id).await? else { return Ok(()) };
    let facts = facts_of(&row.log);
    let day = day_of(&dated.value);
    let known = fact(&facts, "date");
    let was = known.map_or_else(|| fact(&facts, "previousDate"), |date| Some(date).filter(|date| *date >= date_of(timed_now(), &dated.zone).as_str()));
    let Some(was) = was.filter(|_| known.unwrap_or("") != day) else { return Ok(()) };
    let mut extra = Obj::new();
    extra.insert("input".into(), json!({ "date": day, "previousDate": was }));
    let line = log_entry(ctx.now(), None, DATE_LINE, Some(if day.is_empty() { "The date was cleared." } else { "The date changed." }), extra);
    let mut line = with_sight(&line, row.log.first().and_then(|started| started.get("sight")).and_then(Value::as_object));
    let mut log = waits_no_more(&row.log);
    let pinned = pinned_of(db_of(ctx)?, &row).await?;
    let left = date_line(&log).filter(|_| row.status == "ended").and_then(|line| s(line, "to")).map(str::to_owned);
    let to = fact(&facts, "field").filter(|_| !comes_again).and_then(|field| wait_ahead(&pinned.definition, &log, field, dated)).or(left);
    let mut kept = log.clone();
    if comes_again {
        line[WAITS] = json!(true);
        line["to"] = json!(to);
    } else if let Some(to) = to {
        leave(&mut log, &row, "The date changed, so the Enrollment left this step.");
        let mut back = line.clone();
        back["back"] = json!(true);
        log.push(back);
        if go_back(ctx, &row, &pinned, log, &to).await? {
            return Ok(());
        }
        line["to"] = json!(to);
    }
    kept.push(line);
    keep_log(ctx, &row, kept).await
}

pub async fn date_came_again(ctx: &Ctx, workflow_id: &str, definition: &Value, trigger: &Value, record_id: &str) -> Result<Option<String>, Error> {
    let Some(row) = run_by(ctx, workflow_id, trigger, record_id).await? else { return Ok(None) };
    if !postponed(&row.log) {
        return Ok(None);
    }
    if row.status == "finished" && madops_base::js::truthy(&definition["settings"]["reentry"]) {
        return keep_log(ctx, &row, waits_no_more(&row.log)).await.map(|()| None);
    }
    let Some(to) = row.log.iter().find_map(|entry| s(entry, "stepId")).map(str::to_owned) else { return Ok(None) };
    let pinned = pinned_of(db_of(ctx)?, &row).await?;
    if !steps_of(&pinned.definition).iter().any(|step| s(step, "id") == Some(&to)) {
        return Ok(None);
    }
    let mut log = waits_no_more(&row.log);
    leave(&mut log, &row, "The date changed, so the Enrollment left this step.");
    log.push(date_entry(ctx, "The time for the changed date came, so the Enrollment began again.", &[("back", json!(true))]));
    if !go_back(ctx, &row, &pinned, log, &to).await? {
        if row.status != "active" {
            return Ok(None);
        }
        let mut log = waits_no_more(&row.log);
        log.push(date_entry(ctx, "The time for the changed date came: the Enrollment begins again after this step.", &[("to", json!(to))]));
        keep_log(ctx, &row, log).await?;
    }
    Ok(Some(row.id))
}
