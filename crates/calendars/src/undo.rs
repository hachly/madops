// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};

use async_trait::async_trait;
use madops_base::collate::locale_compare;
use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::indexmap::IndexMap;
use madops_base::record::state::{RestoredMany, UndoItem, is_state_snapshot, lock_records, trashed_among};
use madops_base::record::{Place, RecordUndoTarget, Restored, db_of, invalid, one, rows, text};
use serde_json::{Value, json};

use crate::availability::{FitOptions, Occurrence, SeriesException, SeriesRule, SeriesSource, Team, fits, held_times, occurrences_of, occurrences_read};
use crate::booking::{BOOKING_KIND, BookingRow, OutsideNext, booking_saved, drop_passed, erased_among, keep_link, keep_occurrence_facts, keep_row_events, load_booking, load_bookings, outside_changed, series_span, tells_changes, tells_contact, with_notices};
use crate::store::{Find, Obj, get_object, kinds, lock_keys, same_value};
use crate::sync::unpark_when;
use crate::time::spoken;
use crate::tools::bookings::{CLOSE_CHECKOUT, Moved, RefundDueCause, by_hand_for, cancelled_event, for_service, holds_it_all, keep_moved_from, keep_visit_due, money_follows, moved_event, priced_by_date, refund_due, refund_due_keys, refund_hours, refuse_double_booking, refused, setting_of, status_changed};
use crate::tools::common::str_of;
use crate::tools::elsewhere::{recheck_clashes_elsewhere, timed};
use crate::tools::people::{also_booking, given_event, new_person, person_event, rest_follows, told_handed};
use crate::tools::rest::held_by_dispute;

const PATH: &str = "entryId";
const ERASED_UNDO: &str = "This booking's Contact was erased, so it changes no more. Nothing was undone.";

fn time_param(at: Option<&Value>) -> Param {
    match at.and_then(Value::as_str) {
        Some(at) => Param::Text(date_parse(at).map_or_else(|| at.to_owned(), iso_ms)),
        None => Param::Null,
    }
}

fn ids_param(state: &Value, key: &str) -> Param {
    state.get(key).and_then(Value::as_array).map_or(Param::Null, |ids| Param::array(&ids.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>()))
}

fn or_null(state: &Value, key: &str) -> Param {
    Param::from_value(state.get(key).unwrap_or(&Value::Null))
}

fn ids_in(state: &Value, key: &str) -> Option<Vec<String>> {
    state.get(key).and_then(Value::as_array).map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

async fn restore_one(db: &Db, place: &Place, id: &str, state: &Value) -> Result<i64, Error> {
    let changed = outside_changed(&OutsideNext {
        status: "coalesce($4, status)",
        start: "coalesce($12::timestamptz, start_at)",
        end: "coalesce($13::timestamptz, end_at)",
        recurrence: "CASE WHEN $15::boolean THEN $16::jsonb ELSE recurrence END",
        exceptions: "CASE WHEN $10::boolean AND recurrence IS NOT NULL THEN $11::jsonb ELSE exceptions END",
    });
    let has = |key: &str| state.as_object().is_some_and(|m| m.contains_key(key));
    let exceptions = state.get("exceptions").filter(|e| e.is_array());
    let rule = state.get("rule").filter(|r| !r.is_null());
    if let (Some(seats), Some(now)) = (state.get("seats").and_then(Value::as_i64), load_booking(db, place, id).await?) {
        if seats != now.seats {
            return Err(invalid(PATH, "Places given back do not come back this way: book them again. Nothing was undone.").into());
        }
    }
    let written = db
        .execute(
            &format!(
                "UPDATE bookings SET status = coalesce($4, status), answers = coalesce($5::jsonb, answers), cancelled_at = $6, contact_id = coalesce($7, contact_id),
       title = CASE WHEN $8::boolean THEN $9 ELSE title END,
       user_ids = coalesce($22::uuid[], user_ids), resource_ids = coalesce($23::uuid[], resource_ids),
       location = CASE WHEN $21::jsonb->>'kind' = location->>'kind' THEN location || ($21::jsonb - 'videoUrl') ELSE coalesce($21::jsonb, location) END,
       exceptions = CASE WHEN CASE WHEN recurrence IS NULL THEN $4 IS NOT NULL ELSE $10::boolean END THEN $11::jsonb ELSE exceptions END,
       start_at = coalesce($12::timestamptz, start_at), end_at = coalesce($13::timestamptz, end_at), time_zone = coalesce($14, time_zone),
       recurrence = CASE WHEN $15::boolean THEN $16::jsonb ELSE recurrence END,
       hold_expires_at = CASE WHEN $17::boolean THEN $18::timestamptz ELSE hold_expires_at END,
       reminders = coalesce($19::jsonb, reminders), reschedules = coalesce($20, reschedules),
       booked_for = CASE WHEN $24::boolean THEN $25 ELSE booked_for END,
       synced_at = CASE WHEN {changed} THEN NULL ELSE synced_at END,
       sync_attempts = CASE WHEN {changed} THEN 0 ELSE sync_attempts END,
       {}
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND erased_at IS NULL",
                unpark_when(&changed)
            ),
            &[
                text(&place.sub_account_id),
                text(&place.account_id),
                text(id),
                or_null(state, "status"),
                state.get("answers").map_or(Param::Null, Param::json),
                or_null(state, "cancelledAt"),
                or_null(state, "contactId"),
                Param::from(has("title")),
                or_null(state, "title"),
                Param::from(exceptions.is_some()),
                Param::json(exceptions.unwrap_or(&json!([]))),
                time_param(state.get("start")),
                time_param(state.get("end")),
                or_null(state, "timeZone"),
                Param::from(rule.is_some()),
                rule.filter(|r| madops_base::js::truthy(r)).map_or(Param::Null, Param::json),
                Param::from(has("holdExpiresAt")),
                time_param(state.get("holdExpiresAt")),
                state.get("reminders").filter(|r| r.is_array()).map_or(Param::Null, Param::json),
                state.get("reschedules").filter(|r| r.is_number()).map_or(Param::Null, Param::from_value),
                state.get("location").filter(|l| l.is_object()).map_or(Param::Null, Param::json),
                ids_param(state, "userIds"),
                ids_param(state, "resourceIds"),
                Param::from(has("bookedFor")),
                or_null(state, "bookedFor"),
            ],
        )
        .await?;
    if written == 0 {
        return Err(invalid(PATH, ERASED_UNDO).into());
    }
    let found = load_bookings(db, place, &[id.to_owned()]).await?;
    let row = found.first();
    if let Some(row) = row.filter(|r| r.recurrence.is_some()) {
        let span = series_span(&occurrences_of(&series_of(row), None)?, row.start_at, row.end_at);
        db.execute(
            "UPDATE bookings SET start_at = $4, end_at = $5, series_end_at = $6 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[text(&place.sub_account_id), text(&place.account_id), text(id), text(&iso_ms(span.start_at)), text(&iso_ms(span.end_at)), span.series_end_at.map_or(Param::Null, |at| text(&iso_ms(at)))],
        )
        .await?;
    }
    if row.is_some_and(|r| r.public_token.is_some()) {
        keep_link(db, id).await?;
    }
    let bumped = one(db, "UPDATE records SET version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
    Ok(bumped.and_then(|b| b.str("version")).and_then(|v| v.parse().ok()).unwrap_or(0))
}

fn series_of(row: &BookingRow) -> SeriesSource<'_> {
    SeriesSource { start_at: row.start_at, end_at: row.end_at, recurrence: row.recurrence.as_ref(), exceptions: &row.exceptions }
}

fn held_before(row: &BookingRow, s: &Value) -> BookingRow {
    let mut before = row.clone();
    if let Some(status) = s.get("status").and_then(Value::as_str) {
        before.status = status.to_owned();
    }
    if let Some(contact) = s.get("contactId").and_then(Value::as_str) {
        before.contact_id = contact.to_owned();
    }
    before.user_ids = ids_in(s, "userIds").unwrap_or(before.user_ids);
    before.resource_ids = ids_in(s, "resourceIds").unwrap_or(before.resource_ids);
    if let Some(start) = s.get("start").and_then(Value::as_str) {
        before.start_at = date_parse(start).unwrap_or(i64::MIN);
    }
    if let Some(end) = s.get("end").and_then(Value::as_str) {
        before.end_at = date_parse(end).unwrap_or(i64::MIN);
    }
    if let Some(zone) = s.get("timeZone").and_then(Value::as_str) {
        before.time_zone = zone.to_owned();
    }
    if let Some(rule) = s.get("rule").filter(|r| !r.is_null()) {
        before.recurrence = SeriesRule::from_value(rule);
        before.recurrence_raw = rule.clone();
    }
    if let Some(exceptions) = s.get("exceptions").filter(|e| e.is_array()) {
        before.exceptions = SeriesException::list(exceptions);
        before.exceptions_raw = exceptions.clone();
    }
    before.reschedules = Some(s.get("reschedules").and_then(Value::as_i64).unwrap_or(row.reschedules.unwrap_or(0)));
    before
}

struct MovedAt {
    date: Option<String>,
    start: i64,
    end: i64,
    previous_start: i64,
}

pub struct PutBack {
    pub row: BookingRow,
    pub before: BookingRow,
    pub given: bool,
    moved: Vec<MovedAt>,
    back: Vec<Occurrence>,
    gone: Vec<Occurrence>,
    taken: Vec<Occurrence>,
}

fn key_of(o: &Occurrence) -> String {
    o.original_date.clone().unwrap_or_default()
}

pub fn live_of(row: &BookingRow) -> Result<Vec<Occurrence>, Error> {
    if row.status == "cancelled" {
        return Ok(Vec::new());
    }
    Ok(occurrences_of(&series_of(row), None)?.into_iter().filter(|o| o.state != "cancelled").collect())
}

fn keyed(list: Vec<Occurrence>) -> Vec<(String, Occurrence)> {
    let mut out: Vec<(String, Occurrence)> = Vec::new();
    for o in list {
        let key = key_of(&o);
        match out.iter_mut().find(|(k, _)| *k == key) {
            Some(entry) => entry.1 = o,
            None => out.push((key, o)),
        }
    }
    out
}

pub fn put_back_of(row: BookingRow, before: BookingRow, now: i64) -> Result<PutBack, Error> {
    let had = keyed(live_of(&before)?);
    let has = keyed(live_of(&row)?);
    let series = row.recurrence.is_some();
    let ahead = |end: i64| !series || end > now;
    let mut moved: Vec<MovedAt> = Vec::new();
    let mut back: Vec<Occurrence> = Vec::new();
    for (key, o) in &has {
        match had.iter().find(|(k, _)| k == key) {
            None => back.push(o.clone()),
            Some((_, w)) if w.start != o.start || w.end != o.end => moved.push(MovedAt { date: o.original_date.clone(), start: o.start, end: o.end, previous_start: w.start }),
            Some(_) => {}
        }
    }
    let gone: Vec<Occurrence> = had.iter().filter(|(key, _)| !has.iter().any(|(k, _)| k == key)).map(|(_, o)| o.clone()).collect();
    let held = |of: &BookingRow| if of.status == "cancelled" { Ok(Vec::new()) } else { held_times(&series_of(of), None) };
    let had_held = held(&before)?;
    let given_over = before.user_ids != row.user_ids || before.resource_ids != row.resource_ids;
    let mut taken = held(&row)?;
    taken.retain(|o| o.end > now && (given_over || !had_held.iter().any(|w| key_of(w) == key_of(o) && w.start == o.start && w.end == o.end)));
    for o in taken.iter_mut().filter(|o| !given_over && had.iter().any(|(k, w)| *k == key_of(o) && w.start == o.start)) {
        o.start = o.start.max(now);
    }
    Ok(PutBack {
        moved: moved.into_iter().filter(|m| ahead(m.end)).collect(),
        back: back.into_iter().filter(|o| ahead(o.end)).collect(),
        gone: gone.into_iter().filter(|o| ahead(o.end)).collect(),
        taken,
        row,
        before,
        given: false,
    })
}

fn clash(o: &Occurrence, zone: &str, why: &str) -> ToolError {
    invalid(PATH, format!("It cannot go back to {}: {why} Nothing was undone.", spoken(o.start, zone, true)))
}

async fn check_taken(ctx: &Ctx, db: &Db, place: &Place, p: &PutBack, cal: &Obj, except: &[String], now: i64) -> Result<(), Error> {
    let row = &p.row;
    if row.status == "held" && row.hold_expires_at.is_some_and(|at| at <= now) {
        return Err(invalid(PATH, "Its hold until payment ran out since, so it cannot come back held: book it again. Nothing was undone.").into());
    }
    let from = p.taken.iter().map(|o| o.start).min().unwrap_or(i64::MAX);
    let to = p.taken.iter().map(|o| o.end).max().unwrap_or(i64::MIN);
    let team = Team { user_ids: row.user_ids.clone(), resource_ids: row.resource_ids.clone() };
    let setting = by_hand_for(ctx, &setting_of(ctx, db, place, &cal.id, &also_booking(&cal.data, &team), from, to, now, except).await?);
    let live = live_of(row)?;
    for o in &p.taken {
        let fit = fits(&setting, &team, o.start, o.end, row.seats, FitOptions::default());
        if !fit.ok {
            return Err(clash(o, &row.time_zone, &refused(&setting, &fit, o.start, o.end, PATH, "").message).into());
        }
        if live.iter().any(|other| key_of(other) != key_of(o) && other.start < o.end && o.start < other.end) {
            return Err(clash(o, &row.time_zone, "Another occurrence of this series is then.").into());
        }
    }
    match refuse_double_booking(ctx, db, place, &cal.id, (&row.contact_id, row.booked_for.as_deref()), &p.taken, except, PATH, None).await {
        Err(Error::Tool(error)) => match p.taken.first() {
            Some(first) => Err(clash(first, &row.time_zone, &error.message).into()),
            None => Err(Error::Tool(error)),
        },
        other => other,
    }
}

fn count(cal: &Value, key: &str) -> usize {
    cal.get(key).and_then(Value::as_array).map_or(0, Vec::len)
}

fn tells(cal: &Value, kind: &str) -> (bool, bool) {
    if kind == "booked" {
        return (count(cal, "confirmations") > 0 || count(cal, "notifyEmails") > 0, count(cal, "confirmations") > 0);
    }
    (tells_changes(cal, kind), tells_contact(cal, kind))
}

struct Change {
    kind: &'static str,
    items: Vec<Value>,
    whole: bool,
}

pub fn item(date: &Option<String>, start: Option<i64>, previous: Option<i64>) -> Value {
    json!({ "date": date, "start": start.map(iso_ms), "previousStart": previous.map(iso_ms) })
}

fn change_of(p: &PutBack, now: i64) -> Option<Change> {
    let whole_back = p.before.status == "cancelled" && p.row.status != "cancelled";
    let whole_gone = p.before.status != "cancelled" && p.row.status == "cancelled";
    let series = p.row.recurrence.is_some();
    if whole_gone || !p.gone.is_empty() {
        return Some(Change { kind: "cancelled", items: p.gone.iter().map(|o| item(&o.original_date, None, Some(o.start))).collect(), whole: series && whole_gone });
    }
    if (whole_back || !p.back.is_empty()) && p.row.status == "held" {
        return None;
    }
    if whole_back || !p.back.is_empty() {
        return Some(Change { kind: "booked", items: p.back.iter().map(|o| item(&o.original_date, Some(o.start), None)).collect(), whole: series && whole_back });
    }
    if p.given && !matches!(p.row.status.as_str(), "held" | "cancelled") {
        let ahead: Vec<Value> = live_of(&p.row).ok()?.iter().filter(|o| o.start > now).map(|o| item(&o.original_date, Some(o.start), None)).collect();
        return Some(Change { kind: "booked", items: ahead, whole: series }).filter(|change| !change.items.is_empty());
    }
    if !p.moved.is_empty() {
        return Some(Change { kind: "moved", items: p.moved.iter().map(|m| item(&m.date, Some(m.start), Some(m.previous_start))).collect(), whole: false });
    }
    None
}

pub fn change_notice(cal: &Value, kind: &str, items: Vec<Value>, more: &[(&str, Option<Value>)]) -> Vec<Value> {
    if !tells(cal, kind).0 {
        return Vec::new();
    }
    let mut notice = json!({ "kind": kind, "items": items });
    for (key, value) in more {
        if let Some(value) = value {
            notice[*key] = value.clone();
        }
    }
    vec![notice]
}

pub fn visit_notices(kind: &str, visit: &str, services: &[(&Value, Vec<Value>)], quiet: bool) -> Vec<Vec<Value>> {
    let items: Vec<Vec<Value>> = services
        .iter()
        .map(|(cal, items)| {
            let named = |mut item: Value| {
                item["service"] = cal["name"].clone();
                item
            };
            items.iter().cloned().map(named).collect()
        })
        .collect();
    let teller = services.iter().position(|(cal, _)| !quiet && tells(cal, kind).1);
    let notice = |(i, (cal, _)): (usize, &(&Value, Vec<Value>))| match tells(cal, kind).0 {
        _ if teller == Some(i) => vec![json!({ "kind": kind, "items": items.concat(), "visit": visit })],
        true => vec![json!({ "kind": kind, "items": items[i], "staffOnly": true })],
        false => Vec::new(),
    };
    services.iter().enumerate().map(notice).collect()
}

pub fn notices_of(puts: &[PutBack], cals: &HashMap<String, Obj>, now: i64) -> HashMap<String, Vec<Value>> {
    let mut out: HashMap<String, Vec<Value>> = HashMap::new();
    let changes: Vec<(&BookingRow, &Value, Change)> = puts.iter().filter_map(|p| Some((&p.row, &cals.get(&p.row.calendar_id)?.data, change_of(p, now)?))).collect();
    for (row, cal, change) in &changes {
        if out.contains_key(&row.id) {
            continue;
        }
        let together: Vec<_> = changes.iter().filter(|(r, ..)| r.recurrence.is_none() && r.visit_id == row.visit_id).collect();
        if let Some(visit) = row.visit_id.as_deref().filter(|_| together.len() > 1 && together.iter().all(|(.., c)| c.kind == change.kind)) {
            let services: Vec<_> = together.iter().map(|(_, cal, c)| (*cal, c.items.clone())).collect();
            out.extend(together.iter().map(|(r, ..)| r.id.clone()).zip(visit_notices(change.kind, visit, &services, false)));
            continue;
        }
        out.insert(row.id.clone(), change_notice(cal, change.kind, change.items.clone(), &[("whole", change.whole.then(|| json!(true)))]));
    }
    out
}

fn paid(row: &BookingRow) -> bool {
    matches!(str_of(&row.payment, "status"), Some("paid" | "part-paid"))
}

fn untold(p: &PutBack) -> bool {
    let kind = if !p.moved.is_empty() {
        "moved"
    } else if !p.back.is_empty() || p.before.status == "cancelled" && p.row.status != "cancelled" {
        "cancelled"
    } else {
        "booked"
    };
    let last = p.row.notices.as_array().and_then(|all| all.iter().rev().find(|n| n["kind"] != "follow-up"));
    last.is_some_and(|n| {
        n["quiet"] == true && n["kind"] == kind && (kind != "moved" || n["items"].as_array().is_some_and(|items| items.iter().any(|i| p.moved.iter().any(|m| i["start"] == iso_ms(m.previous_start)))))
    })
}

async fn events_of(ctx: &Ctx, p: &PutBack, cal: &Value) -> Result<(), Error> {
    let (row, before) = (&p.row, &p.before);
    let quiet = untold(p);
    if before.status != "cancelled" && row.status == "cancelled" {
        cancelled_event(ctx, before, cal, None, p.gone.iter().map(|o| o.start).min().unwrap_or(before.start_at), None, None, p.gone.len().max(1), quiet).await?;
        let ids = row.payment.get("paymentIds").and_then(Value::as_array).map_or(0, Vec::len);
        if let Some(hours) = refund_hours(cal, row, None, row.start_at, false, ctx.now()).filter(|_| ids > 0) {
            refund_due(ctx, row, cal, &RefundDueCause::Contact(hours));
        }
        return Ok(());
    }
    for (i, o) in p.gone.iter().enumerate() {
        cancelled_event(ctx, before, cal, o.original_date.as_deref(), o.start, None, None, if i == 0 { p.gone.len() } else { 0 }, quiet).await?;
    }
    if before.status == "cancelled" && row.status != "cancelled" {
        let resolved = paid(row).then(|| ("attentionResolved", json!(refund_due_keys(row))));
        status_changed(ctx, row, "cancelled", &row.status, None, row.start_at, resolved);
        if let Some(back) = row.payment.get("goesBack").filter(|back| paid(row) && above_zero(back.get("amountMicros"))) {
            let from = holds_it_all(ctx, &row.payment, back["amountMicros"].as_f64().unwrap_or(0.0)).await?;
            refund_due(ctx, row, cal, &RefundDueCause::Overpaid(back.clone(), from));
        }
    } else {
        let statuses: Vec<(String, String)> = occurrences_read(&row.occurrence_source(), None)?.into_iter().map(|o| (o.original_date.unwrap_or_default(), o.status)).collect();
        for o in &p.back {
            let key = key_of(o);
            let to = statuses.iter().rev().find(|(k, _)| *k == key).map_or("booked", |(_, s)| s.as_str());
            status_changed(ctx, row, "cancelled", to, o.original_date.as_deref(), o.start, None);
        }
    }
    for (i, m) in p.moved.iter().enumerate() {
        let moved = Moved { quiet, date: m.date.as_deref(), start: m.start, end: m.end, previous_start: m.previous_start };
        moved_event(ctx, before, row, cal, &moved, None, if i == 0 { p.moved.len() } else { 0 }).await?;
    }
    Ok(())
}

async fn calendar_of(db: &Db, place: &Place, id: &str) -> Result<Obj, Error> {
    get_object(db, place, kinds::CALENDAR, id, Find { lock: false, trash: true }).await
}

async fn was_given(db: &Db, place: &Place, id: &str, after: &Value) -> Result<bool, Error> {
    let entry = one(
        db,
        "SELECT e.action FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
          WHERE l.account_id = $1 AND l.sub_account_id = $2 AND l.record_kind = $3 AND l.record_id = $4 AND l.after = $5::jsonb ORDER BY l.version_after DESC LIMIT 1",
        &[text(&place.account_id), text(&place.sub_account_id), text(BOOKING_KIND), text(id), Param::json(after)],
    )
    .await?;
    Ok(entry.is_some_and(|e| e.string("action") == "calendars.bookings.update"))
}

async fn refuse_split_visit(db: &Db, place: &Place, puts: &[PutBack], was: &HashMap<String, Value>, cals: &HashMap<String, Obj>) -> Result<(), Error> {
    let back: HashSet<&str> = puts.iter().map(|p| p.row.id.as_str()).collect();
    let mut visits: HashSet<String> = HashSet::new();
    for p in puts {
        let Some(visit) = &p.row.visit_id else { continue };
        if !visits.insert(visit.clone()) {
            continue;
        }
        let after = was.get(&p.row.id).cloned().unwrap_or(Value::Null);
        let entry = one(
            db,
            "SELECT entry_id::text FROM activity_log_lines WHERE account_id = $1 AND sub_account_id = $2 AND record_kind = $3 AND record_id = $4 AND after = $5::jsonb
        ORDER BY version_after DESC, line DESC LIMIT 1",
            &[text(&place.account_id), text(&place.sub_account_id), text(BOOKING_KIND), text(&p.row.id), Param::json(&after)],
        )
        .await?;
        let Some(entry) = entry else { continue };
        let changed = rows(
            db,
            "SELECT DISTINCT b.id::text, b.calendar_id::text FROM activity_log_lines l
         JOIN bookings b ON b.sub_account_id = l.sub_account_id AND b.account_id = l.account_id AND b.id::text = l.record_id::text
        WHERE l.account_id = $1 AND l.sub_account_id = $2 AND l.entry_id = $3 AND l.record_kind = $4 AND b.visit_id = $5",
            &[text(&place.account_id), text(&place.sub_account_id), text(&entry.string("entry_id")), text(BOOKING_KIND), text(visit)],
        )
        .await?;
        if let Some(left) = changed.iter().find(|b| !back.contains(b.string("id").as_str())) {
            let calendar_id = left.string("calendar_id");
            let name = match cals.get(&calendar_id).and_then(|c| c.data.get("name")).filter(|n| !n.is_null()) {
                Some(name) => name.clone(),
                None => calendar_of(db, place, &calendar_id).await?.data.get("name").cloned().unwrap_or(Value::Null),
            };
            let name = name.as_str().map_or_else(|| madops_base::json::stringify(&name), str::to_owned);
            return Err(invalid(PATH, format!("Nothing could be undone: {name} was edited since, and a visit goes back whole or not at all.")).into());
        }
    }
    Ok(())
}

fn above_zero(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n > 0.0),
        Some(Value::String(s)) => s.trim().parse::<f64>().is_ok_and(|n| n > 0.0),
        _ => false,
    }
}

pub async fn money_went_back(ctx: &Ctx, payment: &Value) -> Result<bool, Error> {
    let amount = |v: &Value, key: &str| above_zero(v.get(key).and_then(|r| r.get("amountMicros")));
    if str_of(payment, "status") == Some("refunded") || amount(payment, "refunded") {
        return Ok(true);
    }
    for id in payment.get("paymentIds").and_then(Value::as_array).into_iter().flatten() {
        let read = match ctx.tools().call("payments.payments.get", json!({ "id": id })).await?.into_result() {
            Ok(read) => read,
            Err(error) if error.code == ErrorCode::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        if amount(&read, "refunded") || amount(&read, "refunding") {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn refuse_refunded(ctx: &Ctx, p: &PutBack) -> Result<(), Error> {
    if p.before.status == "cancelled" && p.row.status != "cancelled" && money_went_back(ctx, &p.row.payment).await? {
        return Err(invalid(PATH, "It cannot come back: its payment was refunded. Book it again.").into());
    }
    Ok(())
}

pub struct BookingUndo;

#[async_trait]
impl RecordUndoTarget for BookingUndo {
    fn includes(&self) -> Vec<String> {
        vec!["payments.payments.get".to_owned(), CLOSE_CHECKOUT.to_owned()]
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        Ok(lock_records(db, place, &[record_id.to_owned()]).await?.get(record_id).copied())
    }

    fn can_lock_many(&self) -> bool {
        true
    }

    fn can_restore_many(&self) -> bool {
        true
    }

    async fn lock_versions(&self, db: &Db, place: &Place, record_ids: &[String]) -> Result<Option<IndexMap<String, i64>>, Error> {
        Ok(Some(lock_records(db, place, record_ids).await?))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        Ok(Restored { version: restore_one(db, place, record_id, state).await?, also_changed: None, put: None })
    }

    async fn restore_many(&self, db: &Db, place: &Place, items: &[UndoItem]) -> Result<Option<IndexMap<String, RestoredMany>>, Error> {
        let mut out = IndexMap::new();
        for item in items {
            let version = restore_one(db, place, &item.record_id, &item.state).await?;
            out.insert(item.record_id.clone(), RestoredMany { version, put: None });
        }
        Ok(Some(out))
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let db = db_of(ctx)?;
        let now = ctx.now();
        let mut was: Vec<(String, Value)> = Vec::new();
        for item in items {
            let value = item.was.clone().unwrap_or_else(|| json!({}));
            match was.iter_mut().find(|(id, _)| *id == item.record_id) {
                Some(entry) => entry.1 = value,
                None => was.push((item.record_id.clone(), value)),
            }
        }
        let ids: Vec<String> = was.iter().map(|(id, _)| id.clone()).collect();
        let mut found = load_bookings(db, place, &ids).await?;
        found.sort_by(|a, b| a.start_at.cmp(&b.start_at).then_with(|| locale_compare(&a.id, &b.id)));
        let own: Vec<String> = items.iter().filter(|i| !i.was.as_ref().is_some_and(is_state_snapshot)).map(|i| i.record_id.clone()).collect();
        if !trashed_among(db, place, &own).await?.is_empty() {
            return Err(invalid(PATH, "This booking is in the trash with its Contact: restore the Contact first, then undo this. Nothing was undone.").into());
        }
        if !erased_among(db, place, &own).await?.is_empty() {
            return Err(invalid(PATH, ERASED_UNDO).into());
        }
        let empty = json!({});
        let mut puts: Vec<PutBack> = Vec::new();
        for row in found {
            let logged = was.iter().find(|(id, _)| *id == row.id).map_or(&empty, |(_, v)| v);
            let before = held_before(&row, logged);
            let mut put = put_back_of(row, before, now)?;
            put.given = put.before.contact_id != put.row.contact_id && was_given(db, place, &put.row.id, logged).await?;
            puts.push(put);
        }
        let mut cals: HashMap<String, Obj> = HashMap::new();
        for p in &puts {
            if !cals.contains_key(&p.row.calendar_id) {
                cals.insert(p.row.calendar_id.clone(), calendar_of(db, place, &p.row.calendar_id).await?);
            }
        }
        let mut was_of: HashMap<String, Value> = HashMap::new();
        for item in items {
            was_of.insert(item.record_id.clone(), item.was.clone().unwrap_or(Value::Null));
        }
        refuse_split_visit(db, place, &puts, &was_of, &cals).await?;
        for p in &puts {
            refuse_refunded(ctx, p).await?;
        }
        let taking: Vec<&PutBack> = puts.iter().filter(|p| !p.taken.is_empty()).collect();
        if !taking.is_empty() {
            let keys: Vec<String> = taking.iter().flat_map(|p| std::iter::once(p.row.calendar_id.clone()).chain(p.row.user_ids.iter().cloned()).chain(p.row.resource_ids.iter().cloned())).collect();
            lock_keys(db, &keys).await?;
            let except: Vec<String> = puts.iter().map(|p| p.row.id.clone()).collect();
            for p in &taking {
                let Some(cal) = cals.get(&p.row.calendar_id) else { continue };
                let visit = p.row.visit_id.as_ref().is_some_and(|v| puts.iter().filter(|q| q.row.visit_id.as_ref() == Some(v)).count() > 1);
                match check_taken(ctx, db, place, p, cal, &except, now).await {
                    Err(Error::Tool(error)) if visit => return Err(Error::Tool(for_service(str_of(&cal.data, "name").unwrap_or(""), error))),
                    other => other?,
                }
            }
        }
        let notices = notices_of(&puts, &cals, now);
        for p in &puts {
            let cal = cals.get(&p.row.calendar_id);
            let mut row = p.row.clone();
            if p.given {
                new_person(ctx, db, place, &mut row).await?;
            }
            let mut drafts = notices.get(&p.row.id).cloned().unwrap_or_default();
            if untold(p) {
                for n in &mut drafts {
                    n["staffOnly"] = json!(true);
                    n["quiet"] = json!(true);
                }
            }
            let given = p.before.user_ids != p.row.user_ids && p.moved.is_empty() && p.before.status != "cancelled" && p.row.status != "cancelled";
            if let (true, true, Some(cal)) = (given, drafts.is_empty(), cal) {
                drafts = told_handed(&cal.data, &p.before, &p.row, &p.row.user_ids, now)?;
            }
            if !drafts.is_empty() || p.given {
                let next = Value::Array(with_notices(&row.notices, drafts, now));
                db.execute("UPDATE bookings SET notices = $4::jsonb WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(&p.row.id), Param::json(&next)]).await?;
            }
            let reminders = Value::Array(drop_passed(&p.row.reminder_list(), now, "Dropped: its time had passed when the appointment was put back."));
            if !same_value(&reminders, &p.row.reminders) {
                db.execute("UPDATE bookings SET reminders = $4::jsonb WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(&p.row.id), Param::json(&reminders)]).await?;
            }
            let mut kept_row = p.row.clone();
            if let Some(cal) = cal.filter(|_| !p.moved.is_empty()) {
                let dates = p.moved.iter().filter(|m| m.date.is_some()).map(|m| (m.date.clone(), m.previous_start, m.start));
                keep_moved_from(ctx, &cal.data, &mut kept_row, dates.chain(std::iter::once((None, p.before.start_at, p.row.start_at))));
            }
            if let Some(cal) = cal.filter(|_| priced_by_date(&p.row) && p.row.status != "cancelled") {
                money_follows(ctx, &cal.data, &p.before, &mut kept_row, false, false, true).await?;
            }
            if kept_row.payment != p.row.payment || kept_row.lines != p.row.lines {
                db.execute(
                    "UPDATE bookings SET payment = $4::jsonb, lines = $5::jsonb, total = $6::jsonb WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
                    &[text(&place.sub_account_id), text(&place.account_id), text(&p.row.id), Param::json(&kept_row.payment), Param::json(&kept_row.lines), Param::from_value(&kept_row.total)],
                )
                .await?;
            }
            if p.before.status == "cancelled" && p.row.status != "cancelled" && held_by_dispute(&kept_row.payment) {
                kept_row.payment["restFailedAt"] = Value::Null;
                db.execute("UPDATE bookings SET payment = $4::jsonb WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(&p.row.id), Param::json(&kept_row.payment)]).await?;
            }
            kept_row.reminders = reminders;
            keep_row_events(db, &kept_row, now).await?;
            if let Some(cal) = cal {
                events_of(ctx, p, &cal.data).await?;
                if given {
                    given_event(ctx, &cal.data, &p.before, &p.row).await?;
                }
                if p.given {
                    person_event(ctx, &cal.data, &p.before, &p.row).await?;
                }
            }
            if given || !p.moved.is_empty() || !p.gone.is_empty() || (p.before.status != "cancelled" && p.row.status == "cancelled") {
                recheck_clashes_elsewhere(ctx, db, place, &timed(&p.before), now).await?;
            }
            let after = keep_occurrence_facts(db, place, kept_row).await?;
            booking_saved(ctx, Some(&p.before), &after)?;
        }
        let again: Vec<&str> = puts.iter().filter(|p| p.before.status == "cancelled" && p.row.status != "cancelled").map(|p| p.row.id.as_str()).collect();
        let crossed = puts.iter().filter(|p| (p.before.status == "cancelled") != (p.row.status == "cancelled"));
        let paid_as: BTreeSet<&String> = crossed.filter_map(|p| p.row.visit_id.as_ref().or(Some(&p.row.id).filter(|id| again.contains(&id.as_str())))).collect();
        for id in paid_as {
            keep_visit_due(ctx, db, place, id).await?;
        }
        let visit_of = |r: &BookingRow| r.visit_id.clone().unwrap_or_else(|| r.id.clone());
        let given: Vec<BookingRow> = puts.iter().filter(|p| p.given).map(|p| p.before.clone()).collect();
        for id in given.iter().map(visit_of).collect::<BTreeSet<_>>() {
            rest_follows(ctx, db, place, &given.iter().filter(|r| visit_of(r) == id).cloned().collect::<Vec<_>>()).await?;
        }
        Ok(())
    }
}
