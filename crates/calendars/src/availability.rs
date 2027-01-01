// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};

use madops_base::context::Ctx;
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::record::{Place, find_records, rows, staff_here, text};
use madops_base::seams::declared::platform::BusinessHoursOf;
use madops_base::shared::native::{self, Schedule};
pub use madops_base::shared::native::Busy;
use madops_base::shared::recurrence::recurrence_instant;
use madops_base::shared::wall_clock;
use serde_json::{Value, json};

use crate::store::kinds;
use crate::time::{windows_on, DAY, Hours, MINUTE, Rule, Span, Window, WeekDay, add_days, covers, intersect, local_of, merge, open_spans, overlaps, resolve_local, rule_dates};

#[derive(Clone, Debug, PartialEq)]
pub struct SeriesSegment {
    pub from: String,
    pub starts_at: String,
    pub day_offset: i64,
}

impl SeriesSegment {
    pub fn from_value(v: &Value) -> Self {
        SeriesSegment {
            from: v.get("from").and_then(Value::as_str).unwrap_or("").to_owned(),
            starts_at: v.get("startsAt").and_then(Value::as_str).unwrap_or("").to_owned(),
            day_offset: v.get("dayOffset").and_then(Value::as_f64).unwrap_or(0.0) as i64,
        }
    }

    pub fn to_value(&self) -> Value {
        json!({ "from": self.from, "startsAt": self.starts_at, "dayOffset": self.day_offset })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SeriesRule {
    pub rule: Rule,
    pub except_dates: Vec<String>,
    pub duration_minutes: i64,
    pub segments: Option<Vec<SeriesSegment>>,
}

fn opt_string(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

impl SeriesRule {
    pub fn from_value(v: &Value) -> Option<Self> {
        if !v.is_object() {
            return None;
        }
        Some(SeriesRule {
            rule: Rule {
                rule: opt_string(v, "rule").unwrap_or_default(),
                time_zone: opt_string(v, "timeZone").unwrap_or_default(),
                starts_on: opt_string(v, "startsOn").unwrap_or_default(),
                starts_at: opt_string(v, "startsAt"),
                count: v.get("count").and_then(Value::as_f64),
                until: opt_string(v, "until"),
            },
            except_dates: v.get("exceptDates").and_then(Value::as_array).map(|a| a.iter().filter_map(|d| d.as_str().map(str::to_owned)).collect()).unwrap_or_default(),
            duration_minutes: v.get("durationMinutes").and_then(Value::as_f64).unwrap_or(0.0) as i64,
            segments: v.get("segments").and_then(Value::as_array).map(|a| a.iter().map(SeriesSegment::from_value).collect()),
        })
    }
}

pub fn segment_at(rule: &SeriesRule, date: &str) -> Option<SeriesSegment> {
    let mut found: Option<&SeriesSegment> = None;
    for s in rule.segments.iter().flatten() {
        if s.from.as_str() <= date && found.is_none_or(|f| s.from >= f.from) {
            found = Some(s);
        }
    }
    found.cloned()
}

pub fn with_segment(rule: &SeriesRule, segment: &SeriesSegment) -> Option<Vec<SeriesSegment>> {
    let kept: Vec<SeriesSegment> = rule.segments.iter().flatten().filter(|s| s.from < segment.from).cloned().collect();
    let before = kept.iter().fold(None::<&SeriesSegment>, |found, s| if found.is_none_or(|f| s.from >= f.from) { Some(s) } else { found });
    let plain = segment.day_offset == 0 && segment.starts_at == rule.rule.starts_at.clone().unwrap_or_else(|| "00:00".into());
    let next = if plain && before.is_none() {
        kept
    } else {
        let mut all = kept;
        all.push(segment.clone());
        all
    };
    if next.is_empty() { None } else { Some(next) }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SeriesException {
    pub original_date: String,
    pub state: String,
    pub start: Option<String>,
    pub end: Option<String>,
    pub status: Option<String>,
    pub reschedules: Option<i64>,
    pub cancelled_at: Option<String>,
    pub no_show_at: Option<String>,
    pub moved_at: Value,
}

impl SeriesException {
    pub fn from_value(v: &Value) -> Self {
        SeriesException {
            original_date: opt_string(v, "originalDate").unwrap_or_default(),
            state: opt_string(v, "state").unwrap_or_default(),
            start: opt_string(v, "start"),
            end: opt_string(v, "end"),
            status: opt_string(v, "status"),
            reschedules: v.get("reschedules").and_then(Value::as_f64).map(|n| n as i64),
            cancelled_at: opt_string(v, "cancelledAt"),
            no_show_at: opt_string(v, "noShowAt"),
            moved_at: v.get("movedAt").cloned().unwrap_or(Value::Null),
        }
    }

    pub fn list(v: &Value) -> Vec<Self> {
        v.as_array().map(|a| a.iter().map(Self::from_value).collect()).unwrap_or_default()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Occurrence {
    pub original_date: Option<String>,
    pub state: &'static str,
    pub start: i64,
    pub end: i64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Range {
    pub from: Option<i64>,
    pub to: Option<i64>,
}

pub fn ms_of(text: &str) -> i64 {
    madops_base::js::date_parse(text).unwrap_or(0)
}

pub struct SeriesSource<'a> {
    pub start_at: i64,
    pub end_at: i64,
    pub recurrence: Option<&'a SeriesRule>,
    pub exceptions: &'a [SeriesException],
}

pub fn occurrences_of(row: &SeriesSource, range: Option<Range>) -> Result<Vec<Occurrence>, Error> {
    let Some(rule) = row.recurrence else {
        return Ok(vec![Occurrence { original_date: None, state: "booked", start: row.start_at, end: row.end_at }]);
    };
    map_series(rule, row.exceptions, |o, _, _| o, range)
}

fn no_show_at(exceptions: &[SeriesException], o: &Occurrence) -> Option<i64> {
    let date = o.original_date.as_deref().unwrap_or("");
    exceptions.iter().find(|e| e.original_date == date).and_then(|e| e.no_show_at.as_deref()).map(ms_of)
}

pub fn held_times(row: &SeriesSource, range: Option<Range>) -> Result<Vec<Occurrence>, Error> {
    let mut found = occurrences_of(row, range)?;
    found.retain_mut(|o| {
        if let Some(at) = no_show_at(row.exceptions, o) {
            o.end = o.end.min(at);
        }
        o.state != "cancelled" && o.start < o.end
    });
    Ok(found)
}

pub fn series_occurrences(rule: &SeriesRule, exceptions: &[SeriesException]) -> Result<Vec<Occurrence>, Error> {
    map_series(rule, exceptions, |o, _, _| o, None)
}

fn map_series<T>(rule: &SeriesRule, exceptions: &[SeriesException], project: impl Fn(Occurrence, usize, usize) -> T, range: Option<Range>) -> Result<Vec<T>, Error> {
    let all = rule_dates(&rule.rule)?;
    let dates: Vec<&String> = if rule.except_dates.is_empty() { all.iter().collect() } else { all.iter().filter(|d| !rule.except_dates.contains(d)).collect() };
    let duration = rule.duration_minutes * MINUTE;
    let range = range.unwrap_or_default();
    let first = range.from.map(|from| iso_ms(from - duration - DAY)[..10].to_owned());
    let last = range.to.map(|to| iso_ms(to + DAY)[..10].to_owned());
    let has_segments = rule.segments.as_ref().is_some_and(|s| !s.is_empty());
    let mut out = Vec::new();
    let count = dates.len();
    for (i, date) in dates.iter().enumerate() {
        let exception = if exceptions.is_empty() { None } else { exceptions.iter().find(|e| &e.original_date == *date) };
        if let Some(e) = exception {
            if e.state == "moved" {
                if let (Some(start), Some(end)) = (e.start.as_deref().filter(|s| !s.is_empty()), e.end.as_deref().filter(|s| !s.is_empty())) {
                    out.push(project(Occurrence { original_date: Some((*date).clone()), state: "moved", start: ms_of(start), end: ms_of(end) }, i + 1, count));
                    continue;
                }
            }
        }
        let segment = segment_at(rule, date);
        let day = match &segment {
            None => (*date).clone(),
            Some(s) => add_days(date, s.day_offset),
        };
        if first.as_ref().is_some_and(|f| day.as_str() < f.as_str()) {
            continue;
        }
        if last.as_ref().is_some_and(|l| day.as_str() > l.as_str()) {
            if exceptions.is_empty() && !has_segments {
                break;
            }
            continue;
        }
        let start = match &segment {
            None => recurrence_instant(&day, rule.rule.starts_at.as_deref().unwrap_or("00:00"), &rule.rule.time_zone),
            Some(s) => resolve_local(&day, &s.starts_at, &rule.rule.time_zone, None).at,
        };
        let state = if exception.is_some_and(|e| e.state == "cancelled") { "cancelled" } else { "booked" };
        out.push(project(Occurrence { original_date: Some((*date).clone()), state, start, end: start + duration }, i + 1, count));
    }
    Ok(out)
}

pub const SERIES_STATUSES: [&str; 2] = ["booked", "confirmed"];

pub fn series_status_at(series_status: &str, index: usize) -> String {
    if SERIES_STATUSES.contains(&series_status) || index == 1 { series_status.to_owned() } else { "booked".to_owned() }
}

pub struct OccurrenceSource<'a> {
    pub start_at: i64,
    pub end_at: i64,
    pub recurrence: Option<&'a SeriesRule>,
    pub exceptions: &'a [SeriesException],
    pub status: &'a str,
    pub reschedules: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OccurrenceRead {
    pub original_date: Option<String>,
    pub state: &'static str,
    pub start: i64,
    pub end: i64,
    pub index: usize,
    pub count: usize,
    pub status: String,
    pub cancelled: bool,
    pub reschedules: i64,
}

pub fn occurrences_read(row: &OccurrenceSource, range: Option<Range>) -> Result<Vec<OccurrenceRead>, Error> {
    let Some(rule) = row.recurrence else {
        let o = Occurrence { original_date: None, state: "booked", start: row.start_at, end: row.end_at };
        return Ok(vec![OccurrenceRead {
            original_date: o.original_date,
            state: o.state,
            start: o.start,
            end: o.end,
            index: 1,
            count: 1,
            status: row.status.to_owned(),
            cancelled: row.status == "cancelled",
            reschedules: row.reschedules.unwrap_or(0),
        }]);
    };
    let mut entries: HashMap<&str, &SeriesException> = HashMap::new();
    for e in row.exceptions {
        entries.insert(e.original_date.as_str(), e);
    }
    map_series(
        rule,
        row.exceptions,
        |o, index, count| {
            let entry = o.original_date.as_deref().and_then(|d| entries.get(d).copied());
            let cancelled = row.status == "cancelled" || o.state == "cancelled";
            let status = if cancelled {
                "cancelled".to_owned()
            } else if row.status == "held" {
                "held".to_owned()
            } else {
                entry.and_then(|e| e.status.clone()).unwrap_or_else(|| series_status_at(row.status, index))
            };
            let reschedules = entry.and_then(|e| e.reschedules).unwrap_or(if o.state == "moved" { 1 } else { 0 });
            OccurrenceRead { original_date: o.original_date, state: o.state, start: o.start, end: o.end, index, count, status, cancelled, reschedules }
        },
        range,
    )
}

pub fn occurrence_of(row: &OccurrenceSource, original_date: Option<&str>) -> Result<Option<OccurrenceRead>, Error> {
    Ok(occurrences_read(row, None)?.into_iter().find(|o| o.original_date.as_deref() == original_date))
}

pub fn occurrences_between(row: &OccurrenceSource, from: i64, to: i64) -> Result<Vec<OccurrenceRead>, Error> {
    let mut found: Vec<OccurrenceRead> = occurrences_read(row, Some(Range { from: Some(from), to: Some(to) }))?.into_iter().filter(|o| o.start < to && from < o.end).collect();
    found.sort_by_key(|o| o.start);
    Ok(found)
}

pub fn block_occurrences(data: &Value, range: Option<Range>) -> Result<Vec<Occurrence>, Error> {
    let rule = data.get("recurrence").and_then(SeriesRule::from_value);
    let source = SeriesSource {
        start_at: ms_of(data.get("start").and_then(Value::as_str).unwrap_or("")),
        end_at: ms_of(data.get("end").and_then(Value::as_str).unwrap_or("")),
        recurrence: rule.as_ref(),
        exceptions: &[],
    };
    occurrences_of(&source, range)
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

pub struct Who<'a> {
    pub user_ids: &'a [String],
    pub resource_ids: &'a [String],
    pub calendar_ids: &'a [String],
}

pub async fn block_busy(db: &Db, place: &Place, who: &Who<'_>, from: i64, to: i64) -> Result<Vec<Busy>, Error> {
    if who.user_ids.is_empty() && who.resource_ids.is_empty() && who.calendar_ids.is_empty() {
        return Ok(Vec::new());
    }
    let found = rows(
        db,
        "SELECT id, data FROM calendar_objects
     WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND deleted_at IS NULL
       AND (data->>'userId' = ANY ($4::text[]) OR data->>'resourceId' = ANY ($5::text[]) OR data->>'calendarId' = ANY ($6::text[]))
       AND (data->>'start')::timestamptz < $8 AND (data->>'lastEnd')::timestamptz > $7",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(kinds::BLOCK),
            Param::array(who.user_ids),
            Param::array(who.resource_ids),
            Param::array(who.calendar_ids),
            text(&iso_ms(from - DAY)),
            text(&iso_ms(to + DAY)),
        ],
    )
    .await?;
    let mut out = Vec::new();
    for row in &found {
        let id = row.string("id");
        let data = row.value("data");
        for o in block_occurrences(&data, Some(Range { from: Some(from - DAY), to: Some(to + DAY) }))? {
            if o.end < from - DAY || o.start > to + DAY {
                continue;
            }
            out.push(Busy {
                block_id: Some(id.clone()),
                booking_id: None,
                calendar_id: opt_string(&data, "calendarId"),
                user_ids: opt_string(&data, "userId").into_iter().collect(),
                resource_ids: opt_string(&data, "resourceId").into_iter().collect(),
                start: o.start,
                end: o.end,
                seats: 1,
                buffer_before: 0,
                buffer_after: 0,
                same_visit: false,
            });
        }
    }
    Ok(out)
}

pub const NOT_TRASHED: &str = "NOT EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = bookings.sub_account_id AND r.account_id = bookings.account_id AND r.kind = 'booking' AND r.id = bookings.id AND r.deleted_at IS NOT NULL)";

pub fn live() -> String {
    format!("status <> 'cancelled' AND (status <> 'held' OR hold_expires_at > now()) AND {NOT_TRASHED}")
}

pub struct BusyRow {
    pub id: String,
    pub calendar_id: String,
    pub status: String,
    pub start_at: i64,
    pub end_at: i64,
    pub seats: i64,
    pub user_ids: Vec<String>,
    pub resource_ids: Vec<String>,
    pub buffer_before: i64,
    pub buffer_after: i64,
    pub same_visit: bool,
    pub recurrence: Option<SeriesRule>,
    pub exceptions: Vec<SeriesException>,
}

impl BusyRow {
    pub fn from_row(row: &Row) -> Self {
        BusyRow {
            id: row.str("id").unwrap_or_default(),
            calendar_id: row.str("calendar_id").unwrap_or_default(),
            status: row.str("status").unwrap_or_default(),
            start_at: row.ms("start_at").unwrap_or(0),
            end_at: row.ms("end_at").unwrap_or(0),
            seats: row.i64("seats").unwrap_or(0),
            user_ids: strings(&row.value("user_ids")),
            resource_ids: strings(&row.value("resource_ids")),
            buffer_before: row.i64("buffer_before").unwrap_or(0),
            buffer_after: row.i64("buffer_after").unwrap_or(0),
            same_visit: row.bool("same_visit") == Some(true),
            recurrence: SeriesRule::from_value(&row.value("recurrence")),
            exceptions: SeriesException::list(&row.value("exceptions")),
        }
    }

    pub fn series(&self) -> SeriesSource<'_> {
        SeriesSource { start_at: self.start_at, end_at: self.end_at, recurrence: self.recurrence.as_ref(), exceptions: &self.exceptions }
    }
}

pub fn is_class(cal: &Value) -> bool {
    int(cal, "seats") > 1 && cal.get("rental").is_none_or(Value::is_null)
}

pub type Handed = HashMap<(String, i64), Vec<String>>;

pub async fn handed_over(db: &Db, place: &Place, from: i64, to: i64) -> Result<Handed, Error> {
    let found = rows(
        db,
        "SELECT data FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND deleted_at IS NULL
       AND (data->>'start')::timestamptz >= $4 AND (data->>'start')::timestamptz < $5",
        &[text(&place.sub_account_id), text(&place.account_id), text(kinds::HANDOVER), text(&iso_ms(from)), text(&iso_ms(to))],
    )
    .await?;
    let data = found.iter().map(|row| row.value("data"));
    Ok(data.map(|d| ((opt_string(&d, "calendarId").unwrap_or_default(), ms_of(d.get("start").and_then(Value::as_str).unwrap_or(""))), strings(d.get("userIds").unwrap_or(&Value::Null)))).collect())
}

#[allow(clippy::too_many_arguments)]
async fn busy_times(db: &Db, place: &Place, calendar_id: &str, user_ids: &[String], resource_ids: &[String], handed: &Handed, from: i64, to: i64, except_ids: &[String]) -> Result<Vec<Busy>, Error> {
    let mut calendar_ids = vec![calendar_id.to_owned()];
    calendar_ids.extend(handed.iter().filter(|(_, to)| to.iter().any(|id| user_ids.contains(id))).map(|((calendar, _), _)| calendar.clone()));
    let sql = format!(
        "SELECT id, calendar_id, status, start_at, end_at, seats, user_ids, resource_ids, buffer_before, buffer_after, recurrence, exceptions,
       visit_id IN (SELECT visit_id FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($7::uuid[])) AS same_visit
     FROM bookings
     WHERE sub_account_id = $1 AND account_id = $2 AND {}
       AND (calendar_id = ANY ($8::uuid[]) OR user_ids && $3::uuid[] OR resource_ids && $4::uuid[])
       AND start_at < $6 AND coalesce(series_end_at, CASE WHEN recurrence IS NULL THEN end_at ELSE 'infinity'::timestamptz END) > $5
       AND NOT (id = ANY ($7::uuid[]))
     ORDER BY created_at, id",
        live()
    );
    let found = rows(
        db,
        &sql,
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            Param::array(user_ids),
            Param::array(resource_ids),
            text(&iso_ms(from - DAY)),
            text(&iso_ms(to + DAY)),
            Param::array(except_ids),
            Param::array(&calendar_ids),
        ],
    )
    .await?;
    let mut out = outside_busy(db, place, user_ids, from - DAY, to + DAY, except_ids).await?;
    out.extend(busy_elsewhere(db, user_ids, from, to).await?);
    out.extend(block_busy(db, place, &Who { user_ids, resource_ids, calendar_ids: &[calendar_id.to_owned()] }, from, to).await?);
    for row in found.iter().map(BusyRow::from_row) {
        for o in held_times(&row.series(), Some(Range { from: Some(from - DAY), to: Some(to + DAY) }))? {
            if o.end < from - DAY || o.start > to + DAY {
                continue;
            }
            out.push(Busy {
                block_id: None,
                booking_id: Some(row.id.clone()),
                calendar_id: Some(row.calendar_id.clone()),
                user_ids: handed.get(&(row.calendar_id.clone(), o.start)).unwrap_or(&row.user_ids).clone(),
                resource_ids: row.resource_ids.clone(),
                start: o.start,
                end: o.end,
                seats: row.seats,
                buffer_before: row.buffer_before,
                buffer_after: if no_show_at(&row.exceptions, &o).is_some() { 0 } else { row.buffer_after },
                same_visit: row.same_visit,
            });
        }
    }
    Ok(out)
}

pub async fn busy_elsewhere(db: &Db, user_ids: &[String], from: i64, to: i64) -> Result<Vec<Busy>, Error> {
    if user_ids.is_empty() {
        return Ok(Vec::new());
    }
    let found = rows(
        db,
        "SELECT user_ids, start_at, end_at, buffer_before, buffer_after, recurrence, exceptions FROM calendars_users_busy_elsewhere($1::uuid[], $2, $3)",
        &[Param::array(user_ids), text(&iso_ms(from - DAY)), text(&iso_ms(to + DAY))],
    )
    .await?;
    let mut out = Vec::new();
    for row in found.iter().map(BusyRow::from_row) {
        for o in held_times(&row.series(), Some(Range { from: Some(from - DAY), to: Some(to + DAY) }))? {
            if o.end < from - DAY || o.start > to + DAY {
                continue;
            }
            out.push(Busy {
                block_id: None,
                booking_id: None,
                calendar_id: None,
                user_ids: row.user_ids.clone(),
                resource_ids: Vec::new(),
                start: o.start,
                end: o.end,
                seats: 1,
                buffer_before: row.buffer_before,
                buffer_after: if no_show_at(&row.exceptions, &o).is_some() { 0 } else { row.buffer_after },
                same_visit: row.same_visit,
            });
        }
    }
    Ok(out)
}

pub async fn outside_busy(db: &Db, place: &Place, user_ids: &[String], from: i64, to: i64, except_ids: &[String]) -> Result<Vec<Busy>, Error> {
    if user_ids.is_empty() {
        return Ok(Vec::new());
    }
    let found = rows(
        db,
        "SELECT o.data->>'userId' AS user_id, e->>'start' AS start, e->>'end' AS end
     FROM calendar_objects o, jsonb_array_elements(coalesce(o.data->'busy', '[]'::jsonb)) AS e
     WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.kind = $3 AND o.deleted_at IS NULL
       AND o.data->>'kind' = 'calendar' AND o.data->>'status' <> 'disconnected' AND o.data->>'userId' = ANY ($4::text[])
       AND (e ? 'bookingId' OR EXISTS (SELECT 1 FROM jsonb_array_elements(o.data->'calendars') AS c WHERE c->>'id' = e->>'calendarId' AND (c->>'blocks')::boolean))
       AND NOT coalesce(e->>'bookingId' = ANY ($7::text[]), false)
       AND (e->>'start')::timestamptz < $6 AND (e->>'end')::timestamptz > $5",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(kinds::CONNECTION),
            Param::array(user_ids),
            text(&iso_ms(from)),
            text(&iso_ms(to)),
            Param::array(except_ids),
        ],
    )
    .await?;
    Ok(found
        .iter()
        .map(|e| Busy {
            block_id: None,
            booking_id: None,
            calendar_id: None,
            user_ids: vec![e.string("user_id")],
            resource_ids: Vec::new(),
            start: ms_of(&e.string("start")),
            end: ms_of(&e.string("end")),
            seats: 1,
            buffer_before: 0,
            buffer_after: 0,
            same_visit: false,
        })
        .collect())
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Team {
    pub user_ids: Vec<String>,
    pub resource_ids: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct CalRules {
    pub hours: Option<Hours>,
    pub time_zone: String,
    pub notice_minutes: i64,
    pub window_days: i64,
    pub max_per_day: Option<i64>,
    pub buffer_before_minutes: i64,
    pub buffer_after_minutes: i64,
    pub seats: i64,
    pub slot_interval_minutes: i64,
}

fn int(cal: &Value, key: &str) -> i64 {
    cal.get(key).and_then(Value::as_f64).unwrap_or(0.0) as i64
}

impl CalRules {
    pub fn of(cal: &Value) -> Self {
        CalRules {
            hours: cal.get("hours").and_then(Hours::from_value),
            time_zone: opt_string(cal, "timeZone").unwrap_or_default(),
            notice_minutes: int(cal, "noticeMinutes"),
            window_days: int(cal, "windowDays"),
            max_per_day: cal.get("maxPerDay").and_then(Value::as_f64).map(|n| n as i64),
            buffer_before_minutes: int(cal, "bufferBeforeMinutes"),
            buffer_after_minutes: int(cal, "bufferAfterMinutes"),
            seats: int(cal, "seats"),
            slot_interval_minutes: int(cal, "slotIntervalMinutes"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Setting {
    pub calendar_id: String,
    pub cal: Value,
    pub rules: CalRules,
    pub usual: Hours,
    pub user_hours: HashMap<String, Hours>,
    pub resource_hours: HashMap<String, Hours>,
    pub busy: Vec<Busy>,
    pub classes: HashMap<(i64, i64), Team>,
    pub handed: HashMap<i64, Vec<String>>,
    pub now: i64,
    pub window: bool,
    pub by_hand: bool,
}

impl Setting {
    fn rents_units(&self) -> bool {
        self.rules.seats > 1 && !is_class(&self.cal)
    }

    fn names_units(&self) -> bool {
        self.cal["resources"]["pick"] == "one-of"
    }
}

pub fn default_week(time_zone: &str) -> Hours {
    Hours {
        time_zone: time_zone.to_owned(),
        weekly: ["mon", "tue", "wed", "thu", "fri"]
            .iter()
            .map(|day| WeekDay { day: (*day).to_owned(), windows: vec![Window { opens: "09:00".into(), closes: "17:00".into() }] })
            .collect(),
        exceptions: Vec::new(),
        closed: Vec::new(),
    }
}

pub struct TeamHours {
    pub users: HashMap<String, Hours>,
    pub resources: HashMap<String, Hours>,
}

pub async fn hours_of(db: &Db, place: &Place, user_ids: &[String], resource_ids: &[String]) -> Result<TeamHours, Error> {
    let mut users = HashMap::new();
    let mut resources = HashMap::new();
    if !user_ids.is_empty() {
        let found = rows(
            db,
            "SELECT data->>'ownerId' AS owner, data->'hours' AS hours FROM calendar_objects
       WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND deleted_at IS NULL AND data->>'ownerId' = ANY ($4::text[])",
            &[text(&place.sub_account_id), text(&place.account_id), text(kinds::SCHEDULE), Param::array(user_ids)],
        )
        .await?;
        for row in &found {
            if let Some(hours) = Hours::from_value(&row.value("hours")) {
                users.insert(row.string("owner"), hours);
            }
        }
    }
    if !resource_ids.is_empty() {
        let found = rows(
            db,
            "SELECT id, data->'hours' AS hours FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND id = ANY ($4::uuid[]) AND deleted_at IS NULL",
            &[text(&place.sub_account_id), text(&place.account_id), text(kinds::RESOURCE), Param::array(resource_ids)],
        )
        .await?;
        for row in &found {
            if let Some(hours) = Hours::from_value(&row.value("hours")) {
                resources.insert(row.string("id"), hours);
            }
        }
    }
    Ok(TeamHours { users, resources })
}

pub fn teams_of(cal: &Value, picked_user: Option<&str>, round_robin_order: Option<&[String]>) -> Vec<Team> {
    let assignment = cal.get("assignment").cloned().unwrap_or(Value::Null);
    let pool = strings(assignment.get("userIds").unwrap_or(&Value::Null));
    let mode = assignment.get("mode").and_then(Value::as_str).unwrap_or("");
    if mode == NOBODY {
        return Vec::new();
    }
    let users: Vec<Vec<String>> = if pool.is_empty() {
        vec![Vec::new()]
    } else if mode == "collective" {
        vec![pool.clone()]
    } else if mode == "one" {
        vec![vec![pool[0].clone()]]
    } else if let Some(user) = picked_user {
        vec![vec![user.to_owned()]]
    } else {
        round_robin_order.map(<[String]>::to_vec).unwrap_or(pool).into_iter().map(|id| vec![id]).collect()
    };
    let need = cal.get("resources").filter(|r| !r.is_null());
    let resources: Vec<Vec<String>> = match need {
        None => vec![Vec::new()],
        Some(need) => {
            let ids = strings(need.get("resourceIds").unwrap_or(&Value::Null));
            if need.get("pick").and_then(Value::as_str) == Some("all") { vec![ids] } else { ids.into_iter().map(|id| vec![id]).collect() }
        }
    };
    let mut out = Vec::new();
    for u in &users {
        for r in &resources {
            out.push(Team { user_ids: u.clone(), resource_ids: r.clone() });
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fit {
    pub ok: bool,
    pub why: Option<&'static str>,
    pub seats_left: Option<i64>,
}

fn refused(why: &'static str) -> Fit {
    Fit { ok: false, why: Some(why), seats_left: None }
}

fn user_hours<'a>(s: &'a Setting, id: &str) -> &'a Hours {
    s.user_hours.get(id).or(s.rules.hours.as_ref()).unwrap_or(&s.usual)
}

fn open_for(s: &Setting, team: &Team, from: i64, to: i64, duration: i64) -> Vec<Span> {
    let spans = |hours: &Hours| merge(&booking_hours(hours, from, to, duration));
    let mut sets: Vec<Vec<Span>> = Vec::new();
    if let Some(hours) = &s.rules.hours {
        sets.push(spans(hours));
    }
    for id in &team.user_ids {
        sets.push(spans(user_hours(s, id)));
    }
    for id in &team.resource_ids {
        sets.push(s.resource_hours.get(id).map(spans).unwrap_or_default());
    }
    if sets.is_empty() {
        sets.push(spans(&s.usual));
    }
    let mut open = sets[0].clone();
    for next in &sets[1..] {
        open = intersect(&open, next);
    }
    open
}

#[derive(Default)]
pub struct FitOptions<'a> {
    pub open: Option<&'a [Span]>,
    pub skip_rules: bool,
}

pub fn class_team(s: &Setting, team: &Team, start: i64, end: i64) -> Option<Team> {
    let (on, handed) = (s.classes.get(&(start, end)), s.handed.get(&start));
    if on.is_none() && handed.is_none() {
        return None;
    }
    let mut out = on.unwrap_or(team).clone();
    if let Some(users) = handed {
        out.user_ids = users.clone();
    } else if out.user_ids.is_empty() {
        out.user_ids = team.user_ids.clone();
    }
    Some(out)
}

pub fn fits(s: &Setting, team: &Team, start: i64, end: i64, seats: i64, options: FitOptions) -> Fit {
    let class = class_team(s, team, start, end);
    let computed;
    let open: &[Span] = match (options.open, &class) {
        (Some(open), None) => open,
        _ => {
            let mut works = class.as_ref().unwrap_or(team).clone();
            if s.handed.contains_key(&start) {
                works.user_ids = if s.rules.hours.is_some() { Vec::new() } else { team.user_ids.clone() };
            }
            computed = open_for(s, &works, start - DAY, start + DAY, end - start);
            &computed
        }
    };
    let team = class.as_ref().unwrap_or(team);
    if team.resource_ids.iter().any(|id| !s.resource_hours.contains_key(id)) {
        return refused("hours");
    }
    if !s.by_hand && !covers(open, start, end) {
        return refused("hours");
    }
    if !options.skip_rules {
        if !s.by_hand && start < s.now + s.rules.notice_minutes * MINUTE {
            return refused("notice");
        }
        if s.window && start > s.now + s.rules.window_days * DAY {
            return refused("window");
        }
        if s.window && !s.by_hand && day_is_full(s, team, start) {
            return refused("day");
        }
    }
    let before = s.rules.buffer_before_minutes * MINUTE;
    let after = s.rules.buffer_after_minutes * MINUTE;
    let mine = Span { start, end };
    let padded = Span { start: start - before, end: end + after };
    let members: HashSet<&String> = team.user_ids.iter().chain(team.resource_ids.iter()).collect();
    let of_members = |b: &Busy| b.user_ids.iter().chain(b.resource_ids.iter()).any(|id| members.contains(id));
    let holds_the_team = |b: &Busy| if members.is_empty() { b.calendar_id.as_deref() == Some(s.calendar_id.as_str()) } else { of_members(b) };
    let rental = s.rents_units();
    let mut taken = if rental { native::UnitsInUse::of(&s.calendar_id, &s.busy, before, after).most(start, end) } else { 0 };
    for b in &s.busy {
        if b.block_id.is_some() {
            let blocks = match &b.calendar_id {
                Some(c) => *c == s.calendar_id,
                None => of_members(b),
            };
            if blocks && overlaps(padded, Span { start: b.start, end: b.end }) {
                return refused("busy");
            }
            continue;
        }
        if rental && b.calendar_id.as_deref() == Some(s.calendar_id.as_str()) {
            if !s.names_units() || !b.resource_ids.iter().any(|id| team.resource_ids.contains(id)) {
                continue;
            }
        } else if s.rules.seats > 1 && b.calendar_id.as_deref() == Some(s.calendar_id.as_str()) && b.start == start && b.end == end {
            taken += b.seats;
            continue;
        }
        if !holds_the_team(b) {
            continue;
        }
        let theirs = Span { start: b.start - b.buffer_before * MINUTE, end: b.end + b.buffer_after * MINUTE };
        let their_time = Span { start: b.start, end: b.end };
        if overlaps(mine, their_time) || !b.same_visit && (overlaps(padded, their_time) || overlaps(mine, theirs)) {
            return refused("busy");
        }
    }
    let left = s.rules.seats.max(1) - taken;
    if left <= 0 {
        return Fit { ok: false, why: Some("full"), seats_left: Some(0) };
    }
    if left < seats {
        return Fit { ok: false, why: Some("seats"), seats_left: Some(left) };
    }
    Fit { ok: true, why: None, seats_left: if s.rules.seats > 1 { Some(left) } else { None } }
}

pub fn outside_hours(s: &Setting, teams: &[Team], start: i64, end: i64) -> bool {
    !teams.is_empty() && teams.iter().all(|team| fits(s, team, start, end, 1, FitOptions::default()).why == Some("hours"))
}

pub fn working(s: &Setting, team: &Team, start: i64, end: i64) -> bool {
    team.user_ids.iter().all(|id| covers(&merge(&open_spans(user_hours(s, id), start - DAY, end + DAY)), start, end))
}

pub fn closed_on(s: &Setting, team: &Team, start: i64, end: i64) -> bool {
    let mut kept: Vec<&Hours> = s.rules.hours.iter().collect();
    kept.extend(team.user_ids.iter().map(|id| user_hours(s, id)));
    kept.extend(team.resource_ids.iter().filter_map(|id| s.resource_hours.get(id)));
    if kept.is_empty() {
        kept.push(&s.usual);
    }
    kept.into_iter().any(|hours| {
        let date = local_of(start, &hours.time_zone).date;
        let differs = hours.exceptions.iter().chain(&hours.closed).any(|e| e.date == date);
        (differs || windows_on(hours, &date).is_empty()) && !covers(&merge(&open_spans(hours, start - DAY, end + DAY)), start, end)
    })
}

pub fn by_hand_team(setting: &Setting, loose: &Setting, teams: &[Team], occurrences: &[Span], seats: i64, round_robin: bool) -> Option<Team> {
    let free = |t: &Team| occurrences.iter().all(|o| fits(loose, t, o.start, o.end, seats, FitOptions::default()).ok);
    if !round_robin {
        return teams.iter().find(|t| free(t)).cloned();
    }
    let works = |t: &Team| occurrences.iter().all(|o| working(setting, t, o.start, o.end));
    let someone_works = teams.iter().any(works);
    teams.iter().find(|t| free(t) && (!someone_works || works(t))).cloned()
}

pub fn calendar_open(s: &Setting, start: i64, end: i64) -> bool {
    s.rules.hours.as_ref().is_some_and(|hours| covers(&merge(&open_spans(hours, start - DAY, end + DAY)), start, end))
}

fn length_in(spans: &[Span], from: i64, to: i64) -> i64 {
    spans.iter().map(|span| 0.max(span.end.min(to) - span.start.max(from))).sum()
}

pub fn narrowed_by(s: &Setting, teams: &[Team], from: i64, to: i64) -> Team {
    let Some(hours) = &s.rules.hours else { return Team::default() };
    let open = merge(&open_spans(hours, from, to));
    let want = length_in(&open, from, to);
    let offered = merge(&teams.iter().flat_map(|team| open_for(s, team, from, to, 0)).collect::<Vec<_>>());
    if length_in(&intersect(&open, &offered), from, to) >= want {
        return Team::default();
    }
    let lacks = |hours: Option<&Hours>| length_in(&intersect(&open, &hours.map(|h| merge(&open_spans(h, from, to))).unwrap_or_default()), from, to) < want;
    let mut users: Vec<String> = Vec::new();
    let mut resources: Vec<String> = Vec::new();
    for team in teams {
        for id in &team.user_ids {
            if lacks(Some(user_hours(s, id))) && !users.contains(id) {
                users.push(id.clone());
            }
        }
        for id in &team.resource_ids {
            if lacks(s.resource_hours.get(id)) && !resources.contains(id) {
                resources.push(id.clone());
            }
        }
    }
    Team { user_ids: users, resource_ids: resources }
}

fn anchors_of(s: &Setting, team: &Team, from: i64, to: i64) -> Vec<Span> {
    if let Some(hours) = &s.rules.hours {
        return open_spans(hours, from, to);
    }
    let mut anchors = Vec::new();
    for id in &team.user_ids {
        anchors.extend(open_spans(user_hours(s, id), from, to));
    }
    for id in &team.resource_ids {
        if let Some(hours) = s.resource_hours.get(id) {
            anchors.extend(open_spans(hours, from, to));
        }
    }
    if team.user_ids.is_empty() && team.resource_ids.is_empty() {
        anchors.extend(open_spans(&s.usual, from, to));
    }
    anchors
}

fn day_is_full(s: &Setting, team: &Team, start: i64) -> bool {
    let Some(max) = s.rules.max_per_day else { return false };
    let zone = &s.rules.time_zone;
    let day = local_of(start, zone).date;
    let from = resolve_local(&day, "00:00", zone, None).at;
    let to = resolve_local(&add_days(&day, 1), "00:00", zone, None).at;
    let of_day: Vec<&Busy> = s.busy.iter().filter(|b| b.booking_id.is_some() && b.block_id.is_none() && b.calendar_id.as_deref() == Some(s.calendar_id.as_str()) && b.start >= from && b.start < to).collect();
    let count = |pick: &dyn Fn(&Busy) -> bool| of_day.iter().filter(|b| pick(b)).map(|b| format!("{}:{}", b.booking_id.as_deref().unwrap_or(""), b.start)).collect::<HashSet<_>>().len() as i64;
    if team.user_ids.is_empty() {
        return count(&|_| true) >= max;
    }
    team.user_ids.iter().any(|id| count(&|b: &Busy| b.user_ids.contains(id)) >= max)
}

pub fn on_grid(s: &Setting, team: &Team, start: i64) -> bool {
    let step = s.rules.slot_interval_minutes.max(1) * MINUTE;
    anchors_of(s, team, start - DAY, start + 1).iter().any(|a| a.start <= start && start < a.end && (start - a.start) % step == 0)
}

#[derive(Clone, Debug)]
pub struct SlotFound {
    pub start: i64,
    pub end: i64,
    pub team: Team,
    pub seats_left: Option<i64>,
}

fn open_all_week(hours: &Hours) -> bool {
    let plain = Hours { time_zone: "UTC".to_owned(), weekly: hours.weekly.clone(), exceptions: Vec::new(), closed: Vec::new() };
    covers(&merge(&open_spans(&plain, 0, 7 * DAY)), 0, 7 * DAY)
}

fn booking_hours(hours: &Hours, from: i64, to: i64, duration: i64) -> Vec<Span> {
    let until = to + duration.min(7 * DAY);
    let mut spans = open_spans(hours, from, until);
    let end = to + duration;
    if end <= until || !spans.iter().any(|span| span.end >= until) {
        return spans;
    }
    let exceptions: Option<Vec<i64>> = if open_all_week(hours) {
        let mut at: Vec<i64> = hours.exceptions.iter().chain(&hours.closed).map(|e| resolve_local(&e.date, "00:00", &hours.time_zone, None).at).collect();
        at.sort_unstable();
        Some(at)
    } else {
        None
    };
    let mut through = until;
    let mut i = 0;
    while through < end {
        if let Some(exceptions) = &exceptions {
            let next = exceptions.get(i).copied().unwrap_or(end);
            i += 1;
            if next + 2 * DAY <= through {
                continue;
            }
            through = through.max(next.min(end));
            if through >= end {
                break;
            }
        }
        let stop = (through + 8 * DAY).min(end);
        let Some(first) = merge(&open_spans(hours, through, stop)).first().copied() else { break };
        if first.start > through {
            break;
        }
        through = first.end;
        if through < stop {
            break;
        }
    }
    if through > until {
        spans.push(Span { start: until, end: through });
    }
    spans
}

fn day_boundary(date: &str, zone: &str) -> Option<i64> {
    let resolved = resolve_local(date, "00:00", zone, None);
    let at = resolved.at;
    if wall_clock::offset_at(at, zone) % MINUTE != 0 || wall_clock::offset_at(at - 1, zone) % MINUTE != 0 {
        return None;
    }
    match resolved.choices.get(1) {
        Some(repeated) if local_of(repeated - 1, zone).date != date => None,
        _ => Some(at),
    }
}

fn native_span(s: &Span) -> native::Span {
    native::Span { start: s.start, end: s.end }
}

fn schedule(s: &Setting, teams: &[Team], from: i64, to: i64, minutes: i64, seats: i64) -> Option<Schedule> {
    let cal = &s.rules;
    let by_hand = s.by_hand;
    let max_per_day = if s.window && !by_hand { cal.max_per_day } else { None };
    let mut days: Vec<native::Span> = Vec::new();
    if max_per_day.is_some() {
        let last = local_of(to - 1, &cal.time_zone).date;
        let mut date = local_of(from, &cal.time_zone).date;
        let mut start = day_boundary(&date, &cal.time_zone)?;
        while date <= last {
            date = add_days(&date, 1);
            let end = day_boundary(&date, &cal.time_zone)?;
            days.push(native::Span { start, end });
            start = end;
        }
    }
    let mut hours: Vec<Vec<native::Span>> = Vec::new();
    let mut shared: HashMap<String, u32> = HashMap::new();
    let mut index = |value: &Hours| -> u32 {
        let key = serde_json::to_string(value).unwrap_or_default();
        if let Some(id) = shared.get(&key) {
            return *id;
        }
        let id = hours.len() as u32;
        hours.push(booking_hours(value, from - DAY, to, DAY.max(minutes * MINUTE)).iter().map(native_span).collect());
        shared.insert(key, id);
        id
    };
    let mut choices: Vec<native::Team> = Vec::new();
    for (id, team) in teams.iter().enumerate() {
        let mut spans: Vec<u32> = cal.hours.as_ref().map(|h| vec![index(h)]).unwrap_or_default();
        for user in &team.user_ids {
            spans.push(index(user_hours(s, user)));
        }
        let mut missing = false;
        for resource in &team.resource_ids {
            match s.resource_hours.get(resource) {
                None => {
                    missing = true;
                    break;
                }
                Some(value) => spans.push(index(value)),
            }
        }
        if missing {
            continue;
        }
        if spans.is_empty() {
            spans.push(index(&s.usual));
        }
        choices.push(native::Team { id: id as u32, user_ids: team.user_ids.clone(), resource_ids: team.resource_ids.clone(), hours: spans });
    }
    Some(Schedule {
        calendar_id: s.calendar_id.clone(),
        busy: s.busy.clone(),
        starts: None,
        teams: choices,
        hours,
        calendar_hours: cal.hours.is_some(),
        by_hand,
        days,
        max_per_day: max_per_day.map(|n| n as u32),
        earliest: if by_hand { from } else { from.max(s.now + cal.notice_minutes * MINUTE) },
        latest: if s.window { (to - 1).min(s.now + cal.window_days * DAY) } else { to - 1 },
        before: cal.buffer_before_minutes * MINUTE,
        after: cal.buffer_after_minutes * MINUTE,
        capacity: cal.seats,
        requested: seats,
        rental: s.rents_units(),
        named_units: s.names_units(),
        step: cal.slot_interval_minutes.max(1) * MINUTE,
        duration: minutes * MINUTE,
    })
}

fn run_slots(plan: &Schedule) -> Result<Vec<native::Slot>, Error> {
    native::calendar_slots(plan).map_err(Error::other)
}

pub fn available_starts(s: &Setting, teams: &[Team], starts: &[i64], minutes: i64, seats: i64) -> Result<HashSet<i64>, Error> {
    if starts.is_empty() {
        return Ok(HashSet::new());
    }
    let from = starts.iter().copied().min().unwrap_or(0);
    let to = starts.iter().map(|s| s + 1).max().unwrap_or(0);
    let length = minutes * MINUTE;
    let free = |at: &i64| teams.iter().any(|team| fits(s, team, *at, at + length, seats, FitOptions::default()).ok);
    let Some(mut plan) = schedule(s, teams, from, to, minutes, seats) else { return Ok(starts.iter().copied().filter(free).collect()) };
    let (classes, others): (Vec<i64>, Vec<i64>) = starts.iter().partition(|at| teams.first().is_some_and(|t| class_team(s, t, **at, **at + length).is_some()));
    plan.starts = Some(others);
    Ok(run_slots(&plan)?.into_iter().map(|slot| slot.start).chain(classes.into_iter().filter(free)).collect())
}

pub fn slots(s: &Setting, teams: &[Team], from: i64, to: i64, minutes: i64, seats: i64) -> Result<Vec<SlotFound>, Error> {
    let mut found = open_slots(s, teams, from, to, minutes, seats)?;
    let length = minutes * MINUTE;
    let classes: HashSet<i64> = s.classes.keys().filter(|(start, end)| end - start == length).map(|(start, _)| *start).chain(s.handed.keys().copied()).filter(|at| *at >= from && *at < to).collect();
    if classes.is_empty() || teams.is_empty() {
        return Ok(found);
    }
    found.retain(|slot| !classes.contains(&slot.start));
    for start in classes {
        let Some(team) = teams.iter().find(|t| on_grid(s, t, start)) else { continue };
        let fit = fits(s, team, start, start + length, seats, FitOptions::default());
        if fit.ok {
            found.push(SlotFound { start, end: start + length, team: class_team(s, team, start, start + length).unwrap_or_default(), seats_left: fit.seats_left });
        }
    }
    found.sort_by_key(|slot| slot.start);
    Ok(found)
}

pub fn full_classes(s: &Setting, teams: &[Team], from: i64, to: i64, minutes: i64) -> Vec<SlotFound> {
    let full = |start: i64, end: i64| teams.iter().any(|t| on_grid(s, t, start) && fits(s, t, start, end, 1, FitOptions::default()).why == Some("full"));
    let mut found: Vec<SlotFound> = s
        .classes
        .iter()
        .filter(|((start, end), _)| *start >= from && *start < to && end - start == minutes * MINUTE && full(*start, *end))
        .map(|((start, end), team)| SlotFound { start: *start, end: *end, team: team.clone(), seats_left: Some(0) })
        .collect();
    found.sort_by_key(|slot| slot.start);
    found
}

fn open_slots(s: &Setting, teams: &[Team], from: i64, to: i64, minutes: i64, seats: i64) -> Result<Vec<SlotFound>, Error> {
    if let Some(plan) = schedule(s, teams, from, to, minutes, seats) {
        let free = run_slots(&plan)?;
        return free
            .into_iter()
            .map(|slot| {
                let team = teams.get(slot.team as usize).ok_or_else(|| Error::other("Unknown calendar team"))?;
                Ok(SlotFound { start: slot.start, end: slot.start + plan.duration, team: team.clone(), seats_left: slot.seats_left })
            })
            .collect();
    }
    let mut found: HashMap<i64, SlotFound> = HashMap::new();
    let step = s.rules.slot_interval_minutes.max(1) * MINUTE;
    let length = minutes * MINUTE;
    for team in teams {
        let open = open_for(s, team, from - DAY, to, DAY.max(length));
        for anchor in anchors_of(s, team, from - DAY, to) {
            let mut t = anchor.start;
            while t < anchor.end {
                if t >= from && t < to && !found.contains_key(&t) {
                    let fit = fits(s, team, t, t + length, seats, FitOptions { open: Some(&open), skip_rules: false });
                    if fit.ok {
                        found.insert(t, SlotFound { start: t, end: t + length, team: team.clone(), seats_left: fit.seats_left });
                    }
                }
                t += step;
            }
        }
    }
    let mut out: Vec<SlotFound> = found.into_values().collect();
    out.sort_by_key(|s| s.start);
    Ok(out)
}

pub const ROUND_ROBIN_DAYS: i64 = 30;

pub async fn round_robin_order(db: &Db, place: &Place, calendar_id: &str, pool: &[String], contact_id: Option<&str>) -> Result<Vec<String>, Error> {
    let owner = match contact_id {
        Some(id) => find_records(db, place, &[id.to_owned()], false).await?.get(id).and_then(|c| c.owner_id.clone()),
        None => None,
    };
    let sql = format!(
        "SELECT u AS user_id, count(*) FILTER (WHERE created_at > now() - make_interval(days => $4)) AS n, max(created_at) AS last
     FROM bookings, unnest(user_ids) AS u
     WHERE sub_account_id = $1 AND account_id = $2 AND calendar_id = $3 AND {}
     GROUP BY u",
        live()
    );
    let found = rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(calendar_id), text(&ROUND_ROBIN_DAYS.to_string())]).await?;
    let stats: HashMap<String, (f64, i64)> = found.iter().map(|r| (r.string("user_id"), (r.str("n").and_then(|n| n.parse().ok()).unwrap_or(0.0), r.ms("last").unwrap_or(0)))).collect();
    let mut out = pool.to_vec();
    out.sort_by(|a, b| {
        let x = stats.get(a).copied().unwrap_or((0.0, 0));
        let y = stats.get(b).copied().unwrap_or((0.0, 0));
        let owns = |id: &String| owner.as_ref() == Some(id);
        owns(b).cmp(&owns(a)).then(x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal)).then(x.1.cmp(&y.1)).then_with(|| madops_base::json::js_cmp(a, b))
    });
    Ok(out)
}

pub fn pool_of(cal: &Value) -> Team {
    Team {
        user_ids: strings(cal.get("assignment").and_then(|a| a.get("userIds")).unwrap_or(&Value::Null)),
        resource_ids: strings(cal.get("resources").and_then(|r| r.get("resourceIds")).unwrap_or(&Value::Null)),
    }
}

pub async fn gone_from(db: &Db, place: &Place, user_ids: &[String]) -> Result<Vec<String>, Error> {
    let here = staff_here(db, place, user_ids).await?;
    Ok(user_ids.iter().filter(|id| !here.iter().any(|(known, _)| known == *id)).cloned().collect())
}

const NOBODY: &str = "nobody";

pub async fn only_who_is_here(db: &Db, place: &Place, cal: &mut Value) -> Result<(), Error> {
    let pool = pool_of(cal).user_ids;
    let gone = gone_from(db, place, &pool).await?;
    if gone.is_empty() {
        return Ok(());
    }
    let left: Vec<&String> = pool.iter().filter(|id| !gone.contains(id)).collect();
    if left.is_empty() {
        cal["assignment"]["mode"] = json!(NOBODY);
    }
    cal["assignment"]["userIds"] = json!(left);
    Ok(())
}

async fn business_week(ctx: &Ctx, db: &Db, place: &Place) -> Result<Option<Hours>, Error> {
    let Some(business) = ctx.services.seams().find::<dyn BusinessHoursOf>() else { return Ok(None) };
    Ok(Hours::from_value(&business.of(db, &place.account_id, &place.sub_account_id, ctx.now()).await?))
}

pub async fn usual_week(ctx: &Ctx, db: &Db, place: &Place, cal: &Value) -> Result<Hours, Error> {
    Ok(usual_of(cal, business_week(ctx, db, place).await?))
}

fn usual_of(cal: &Value, business: Option<Hours>) -> Hours {
    let zone = cal.get("timeZone").and_then(Value::as_str).unwrap_or_default();
    let Some(mut hours) = business else { return default_week(zone) };
    if !follows_business(cal) {
        hours.time_zone = zone.to_owned();
    }
    if opens_on_closed_days(cal) {
        hours.exceptions.clear();
    }
    hours
}

pub fn opens_on_closed_days(cal: &Value) -> bool {
    cal.get("opensOnClosedDays") == Some(&Value::Bool(true))
}

pub fn follows_business(cal: &Value) -> bool {
    cal.get("followsBusiness") == Some(&Value::Bool(true))
}

pub async fn setting_for(ctx: &Ctx, db: &Db, place: &Place, calendar_id: &str, cal: &Value, from: i64, to: i64, now: i64, except_ids: &[String]) -> Result<Setting, Error> {
    let mut rules = CalRules::of(cal);
    let (mut from, mut to) = (from, to);
    if cal.get("maxPerDay").is_some_and(|v| !v.is_null()) {
        let zone = &rules.time_zone;
        let first = local_of(from, zone).date;
        let last = local_of(to - 1, zone).date;
        from = from.min(resolve_local(&first, "00:00", zone, None).at + DAY);
        to = to.max(resolve_local(&add_days(&last, 1), "00:00", zone, None).at - DAY);
    }
    let mut pool = pool_of(cal);
    let business = business_week(ctx, db, place).await?;
    let closed = business.as_ref().filter(|_| !opens_on_closed_days(cal)).map(|b| b.exceptions.clone()).unwrap_or_default();
    let usual = usual_of(cal, business);
    let mut handed = handed_over(db, place, from - DAY, to + DAY).await?;
    let mut on_classes = Vec::new();
    if is_class(cal) {
        let on = class_people(db, place, calendar_id, from, to).await?;
        on_classes = on.user_ids.iter().chain(handed.iter().filter(|((id, _), _)| id == calendar_id).flat_map(|(_, to)| to)).cloned().collect();
        let gone = gone_from(db, place, &on_classes).await?;
        handed.retain(|_, to| !to.iter().any(|id| gone.contains(id)));
        on_classes.retain(|id| !gone.contains(id));
        pool.user_ids.extend(on_classes.iter().cloned());
        pool.resource_ids.extend(on.resource_ids);
    }
    let mut hours = hours_of(db, place, &pool.user_ids, &pool.resource_ids).await?;
    for own in hours.users.values_mut().chain(hours.resources.values_mut()).chain(rules.hours.as_mut()) {
        own.closed = closed.clone();
    }
    let busy = busy_times(db, place, calendar_id, &pool.user_ids, &pool.resource_ids, &handed, from, to, except_ids).await?;
    let mut classes: HashMap<(i64, i64), Team> = HashMap::new();
    if is_class(cal) {
        for b in busy.iter().filter(|b| b.booking_id.is_some() && b.calendar_id.as_deref() == Some(calendar_id) && b.user_ids.iter().all(|id| on_classes.contains(id))) {
            classes.entry((b.start, b.end)).or_insert_with(|| Team { user_ids: b.user_ids.clone(), resource_ids: b.resource_ids.clone() });
        }
    }
    let handed = if is_class(cal) { handed.into_iter().filter(|((id, _), _)| id == calendar_id).map(|((_, start), to)| (start, to)).collect() } else { HashMap::new() };
    Ok(Setting { calendar_id: calendar_id.to_owned(), cal: cal.clone(), rules, usual, user_hours: hours.users, resource_hours: hours.resources, busy, classes, handed, now, window: true, by_hand: false })
}

async fn class_people(db: &Db, place: &Place, calendar_id: &str, from: i64, to: i64) -> Result<Team, Error> {
    let sql = format!(
        "SELECT coalesce(jsonb_agg(DISTINCT u) FILTER (WHERE u IS NOT NULL), '[]') AS users, coalesce(jsonb_agg(DISTINCT r) FILTER (WHERE r IS NOT NULL), '[]') AS resources
     FROM bookings LEFT JOIN LATERAL unnest(user_ids) AS u ON true LEFT JOIN LATERAL unnest(resource_ids) AS r ON true
     WHERE sub_account_id = $1 AND account_id = $2 AND calendar_id = $3 AND {}
       AND start_at < $5 AND coalesce(series_end_at, CASE WHEN recurrence IS NULL THEN end_at ELSE 'infinity'::timestamptz END) > $4",
        live()
    );
    let found = rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(calendar_id), text(&iso_ms(from - DAY)), text(&iso_ms(to + DAY))]).await?;
    Ok(found.first().map(|row| Team { user_ids: strings(&row.value("users")), resource_ids: strings(&row.value("resources")) }).unwrap_or_default())
}
