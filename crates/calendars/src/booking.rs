// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::LazyLock;

use madops_base::context::{BusinessEventInput, ChangeLine, Ctx};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, same_value};
use madops_base::record::attachments::linked_records;
use madops_base::record::asked::unseen_ids;
use madops_base::record::hooks::RecordMerge;
use madops_base::record::kinds::standard_values;
use madops_base::record::merge::{MergeSpot, fill_merge_fields};
use madops_base::record::merge_fields::contact_merge_text;
use madops_base::record::state::{Taken, assignment_visibility, lock_records, take_again, take_records, trashed_among};
use madops_base::record::{Place, json_object, not_found, one, rows, text};
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, schedule_event};
use madops_base::shared::html::escape_html;
use madops_base::shared::phone::contact_zone;
use madops_base::shared::wall_clock::{OpenHours, shut_until};
use madops_base::tenant::PrincipalKind;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::availability::{Occurrence, OccurrenceRead, OccurrenceSource, SeriesException, SeriesRule, occurrences_read};
use crate::schemas::BOOKING_SOURCES;
use crate::time::{MINUTE, spoken_for};

pub const BOOKING_KIND: &str = "booking";

const NOTICES_KEPT: usize = 10;

pub const NOTICE_FRESH_MS: i64 = 6 * 3_600_000;

fn has_items(v: Option<&Value>) -> bool {
    v.and_then(Value::as_array).is_some_and(|a| !a.is_empty())
}

pub fn tells_changes(cal: &Value, kind: &str) -> bool {
    tells_contact(cal, kind) || has_items(cal.get("notifyEmails"))
}

pub fn tells_contact(cal: &Value, kind: &str) -> bool {
    let own = if kind == "moved" { cal.get("rescheduleMessages") } else { cal.get("cancellationMessages") };
    has_items(cal.get("confirmations")) || has_items(own)
}

pub fn with_notices(notices: &Value, added: Vec<Value>, now: i64) -> Vec<Value> {
    let at = iso_ms(now);
    let mut all: Vec<Value> = notices.as_array().cloned().unwrap_or_default();
    for n in added {
        let mut map = match n {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        map.insert("id".into(), Value::String(new_id()));
        map.insert("at".into(), Value::String(at.clone()));
        map.insert("status".into(), Value::String("queued".into()));
        all.push(Value::Object(map));
    }
    let skip = all.len().saturating_sub(NOTICES_KEPT);
    all.into_iter().skip(skip).collect()
}

#[derive(Clone, Debug)]
pub struct BookingRow {
    pub id: String,
    pub made_by_agent: Option<String>,
    pub calendar_id: String,
    pub contact_id: String,
    pub status: String,
    pub start_at: i64,
    pub end_at: i64,
    pub time_zone: String,
    pub seats: i64,
    pub guests: Value,
    pub user_ids: Vec<String>,
    pub resource_ids: Vec<String>,
    pub buffer_before: i64,
    pub buffer_after: i64,
    pub recurrence_raw: Value,
    pub recurrence: Option<SeriesRule>,
    pub exceptions_raw: Value,
    pub exceptions: Vec<SeriesException>,
    pub series_end_at: Option<i64>,
    pub hold_expires_at: Option<i64>,
    pub payment: Value,
    pub location: Value,
    pub lines: Value,
    pub total: Value,
    pub reminders: Value,
    pub answers: Value,
    pub imported: bool,
    pub outside_event_id: Option<String>,
    pub visit_id: Option<String>,
    pub link_id: Option<String>,
    pub public_token: Option<String>,
    pub source: Option<String>,
    pub reschedules: Option<i64>,
    pub title: Option<String>,
    pub booked_as: Value,
    pub opportunity_id: Option<String>,
    pub occurrence_facts: bool,
    pub notices: Value,
    pub erased_at: Option<String>,
    pub created_at: i64,
    pub cancelled_at: Option<i64>,
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

impl BookingRow {
    pub fn from_row(row: &Row) -> Self {
        let recurrence_raw = row.value("recurrence");
        let exceptions_raw = row.value("exceptions");
        BookingRow {
            id: row.string("id"),
            made_by_agent: row.str("made_by_agent"),
            calendar_id: row.string("calendar_id"),
            contact_id: row.string("contact_id"),
            status: row.string("status"),
            start_at: row.ms("start_at").unwrap_or(0),
            end_at: row.ms("end_at").unwrap_or(0),
            time_zone: row.string("time_zone"),
            seats: row.i64("seats").unwrap_or(0),
            guests: row.value("guests"),
            user_ids: strings(&row.value("user_ids")),
            resource_ids: strings(&row.value("resource_ids")),
            buffer_before: row.i64("buffer_before").unwrap_or(0),
            buffer_after: row.i64("buffer_after").unwrap_or(0),
            recurrence: SeriesRule::from_value(&recurrence_raw),
            recurrence_raw,
            exceptions: SeriesException::list(&exceptions_raw),
            exceptions_raw,
            series_end_at: row.ms("series_end_at"),
            hold_expires_at: row.ms("hold_expires_at"),
            payment: row.value("payment"),
            location: row.value("location"),
            lines: row.value("lines"),
            total: row.value("total"),
            reminders: row.value("reminders"),
            answers: row.value("answers"),
            imported: row.bool("imported").unwrap_or(false),
            outside_event_id: row.str("outside_event_id"),
            visit_id: row.str("visit_id"),
            link_id: row.str("link_id"),
            public_token: row.str("public_token"),
            source: row.str("source"),
            reschedules: row.i64("reschedules"),
            title: row.str("title"),
            booked_as: row.value("booked_as"),
            opportunity_id: None,
            occurrence_facts: row.bool("occurrence_facts").unwrap_or(false),
            notices: row.value("notices"),
            erased_at: row.str("erased_at"),
            created_at: row.ms("created_at").unwrap_or(0),
            cancelled_at: row.ms("cancelled_at"),
        }
    }

    pub fn occurrence_source(&self) -> OccurrenceSource<'_> {
        OccurrenceSource {
            start_at: self.start_at,
            end_at: self.end_at,
            recurrence: self.recurrence.as_ref(),
            exceptions: &self.exceptions,
            status: &self.status,
            reschedules: self.reschedules,
        }
    }

    pub fn set_recurrence(&mut self, raw: Value) {
        self.recurrence = SeriesRule::from_value(&raw);
        self.recurrence_raw = raw;
    }

    pub fn set_exceptions(&mut self, raw: Value) {
        self.exceptions = SeriesException::list(&raw);
        self.exceptions_raw = raw;
    }

    pub fn reminder_list(&self) -> Vec<Value> {
        self.reminders.as_array().cloned().unwrap_or_default()
    }
}

pub const BOOKING_COLUMNS: &str = "id, calendar_id, contact_id, status, start_at, end_at, time_zone, seats, guests, user_ids, resource_ids, buffer_before,
  buffer_after, recurrence, exceptions, series_end_at, hold_expires_at, payment, location, lines, total, reminders, answers, imported,
  outside_event_id, visit_id, link_id, public_token, created_at, cancelled_at, made_by_agent, source, reschedules, title, occurrence_facts, notices, erased_at, booked_as";

pub const FACTS_PER_OCCURRENCE: &str = "occurrence_facts = (recurrence IS NOT NULL)";

fn placed_by(exceptions: &str) -> String {
    format!(
        "(SELECT coalesce(jsonb_agg(jsonb_build_array(e->'originalDate', e->'state', e->'start', e->'end') ORDER BY e->>'originalDate'), '[]'::jsonb) FROM jsonb_array_elements({exceptions}) e WHERE e->>'state' <> 'kept')"
    )
}

pub struct OutsideNext<'a> {
    pub status: &'a str,
    pub start: &'a str,
    pub end: &'a str,
    pub recurrence: &'a str,
    pub exceptions: &'a str,
}

pub fn outside_changed(next: &OutsideNext) -> String {
    format!(
        "(start_at IS DISTINCT FROM {} OR end_at IS DISTINCT FROM {} OR (status = 'cancelled') <> ({} = 'cancelled')
    OR recurrence IS DISTINCT FROM {} OR {} IS DISTINCT FROM {})",
        next.start,
        next.end,
        next.status,
        next.recurrence,
        placed_by("exceptions"),
        placed_by(next.exceptions)
    )
}

pub async fn load_bookings(db: &Db, place: &Place, ids: &[String]) -> Result<Vec<BookingRow>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let found = rows(
        db,
        &format!("SELECT {BOOKING_COLUMNS} FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])"),
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(ids)],
    )
    .await?;
    Ok(found.iter().map(BookingRow::from_row).collect())
}

pub async fn load_booking(db: &Db, place: &Place, id: &str) -> Result<Option<BookingRow>, Error> {
    Ok(load_bookings(db, place, &[id.to_owned()]).await?.into_iter().next())
}

pub async fn booking_trashed(db: &Db, place: &Place, id: &str) -> Result<bool, Error> {
    Ok(trashed_among(db, place, &[id.to_owned()]).await?.contains(id))
}

pub async fn refuse_trashed(db: &Db, place: &Place, id: &str) -> Result<(), Error> {
    if booking_trashed(db, place, id).await? {
        return Err(not_found().into());
    }
    Ok(())
}

pub async fn erased_among(db: &Db, place: &Place, ids: &[String]) -> Result<HashSet<String>, Error> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let found = rows(
        db,
        "SELECT id FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND erased_at IS NOT NULL",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(ids)],
    )
    .await?;
    Ok(found.iter().map(|r| r.string("id")).collect())
}

pub async fn refuse_erased(db: &Db, place: &Place, id: &str) -> Result<(), Error> {
    if erased_among(db, place, &[id.to_owned()]).await?.contains(id) {
        return Err(not_found().into());
    }
    Ok(())
}

pub async fn visible_only(ctx: &Ctx, db: &Db, place: &Place, found: Vec<BookingRow>) -> Result<Vec<BookingRow>, Error> {
    let ids: Vec<String> = found.iter().map(|b| b.contact_id.clone()).collect();
    let contacts = assignment_visibility(ctx, db, place, &ids).await?;
    Ok(found.into_iter().filter(|b| contacts.get(&b.contact_id).copied().unwrap_or(false)).collect())
}

pub async fn bookings_taken(db: &Db, place: &Place, id: &str, visit: bool) -> Result<Vec<(String, String)>, Error> {
    let found = rows(
        db,
        "SELECT v.id, v.contact_id FROM bookings b JOIN bookings v ON v.sub_account_id = b.sub_account_id AND v.account_id = b.account_id AND (v.id = b.id OR ($4::boolean AND v.visit_id = b.visit_id))
      WHERE b.sub_account_id = $1 AND b.account_id = $2 AND b.id = $3 ORDER BY v.id",
        &[text(&place.sub_account_id), text(&place.account_id), text(id), Param::from(visit)],
    )
    .await?;
    Ok(found.iter().map(|r| (r.string("id"), r.string("contact_id"))).collect())
}

pub async fn take_under_contact(db: &Db, place: &Place, id: &str, visit: bool) -> Result<(), Error> {
    take_again(
        db,
        "This booking's Contact is being merged. Send this again.",
        || async move {
            let before = bookings_taken(db, place, id, visit).await?;
            let booking_ids: Vec<String> = before.iter().map(|b| b.0.clone()).collect();
            let mut all: Vec<String> = before.iter().map(|b| b.1.clone()).collect();
            all.extend(booking_ids.iter().cloned());
            take_records(db, place, &all, &booking_ids).await?;
            let after = bookings_taken(db, place, id, visit).await?;
            Ok(if after == before { Taken::Done(()) } else { Taken::MovedSince })
        },
        None,
    )
    .await
}

pub struct Versioned {
    pub row: BookingRow,
    pub version: i64,
}

pub async fn record_version(db: &Db, place: &Place, id: &str) -> Result<i64, Error> {
    let found = one(db, "SELECT version FROM records WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
    Ok(found.and_then(|r| r.str("version")).and_then(|v| v.parse::<f64>().ok()).map_or(1, |v| v as i64))
}

pub async fn visible_booking(ctx: &Ctx, db: &Db, place: &Place, id: &str, lock: bool) -> Result<Versioned, Error> {
    let versions = if lock { Some(lock_records(db, place, &[id.to_owned()]).await?) } else { None };
    let Some(row) = load_booking(db, place, id).await? else { return Err(not_found().into()) };
    let Some(row) = visible_only(ctx, db, place, vec![row]).await?.into_iter().next() else { return Err(not_found().into()) };
    if lock {
        refuse_trashed(db, place, id).await?;
        refuse_erased(db, place, id).await?;
    }
    let version = match versions.as_ref().and_then(|v| v.get(id).copied()) {
        Some(v) => v,
        None => record_version(db, place, id).await?,
    };
    Ok(Versioned { row, version })
}

pub const OPPORTUNITY_KIND: &str = "opportunity";

pub async fn with_opportunities(ctx: &Ctx, db: &Db, place: &Place, found: Vec<BookingRow>) -> Result<Vec<BookingRow>, Error> {
    let kind = ctx.tenant.principal.kind;
    if found.is_empty() || kind == PrincipalKind::Visitor || kind == PrincipalKind::Member {
        return Ok(found.into_iter().map(|mut row| {
            row.opportunity_id = None;
            row
        }).collect());
    }
    let ids: Vec<String> = found.iter().map(|r| r.id.clone()).collect();
    let linked = linked_records(db, place, &ids).await?;
    let mut opportunity_ids: Vec<String> = Vec::new();
    for list in linked.values() {
        for o in list {
            if o.kind == OPPORTUNITY_KIND && !opportunity_ids.contains(&o.id) {
                opportunity_ids.push(o.id.clone());
            }
        }
    }
    let unseen: HashSet<String> = if opportunity_ids.is_empty() { HashSet::new() } else { unseen_ids(ctx, place, &opportunity_ids).await?.into_iter().collect() };
    Ok(found
        .into_iter()
        .map(|mut row| {
            row.opportunity_id = linked.get(&row.id).and_then(|list| list.iter().filter(|o| o.kind == OPPORTUNITY_KIND && !unseen.contains(&o.id)).next_back()).map(|o| o.id.clone());
            row
        })
        .collect())
}

pub async fn notes_of(db: &Db, place: &Place, ids: &[String]) -> Result<Vec<(String, Vec<String>)>, Error> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let found = rows(
        db,
        "SELECT l.record_id, l.note_id FROM record_note_records l
     JOIN record_notes n ON n.sub_account_id = l.sub_account_id AND n.account_id = l.account_id AND n.id = l.note_id AND n.deleted_at IS NULL
     WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.record_id = ANY ($3::uuid[])
     ORDER BY n.created_at, n.id",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(ids)],
    )
    .await?;
    for row in &found {
        let record = row.string("record_id");
        let note = row.string("note_id");
        match out.iter_mut().find(|(id, _)| *id == record) {
            Some((_, notes)) => notes.push(note),
            None => out.push((record, vec![note])),
        }
    }
    Ok(out)
}

pub fn notes_for<'a>(notes: &'a [(String, Vec<String>)], id: &str) -> &'a [String] {
    notes.iter().find(|(r, _)| r == id).map(|(_, n)| n.as_slice()).unwrap_or(&[])
}

pub fn source_of(row: &BookingRow) -> Value {
    if let Some(source) = row.source.as_deref().filter(|s| BOOKING_SOURCES.contains(s)) {
        return Value::String(source.to_owned());
    }
    if row.imported {
        return Value::String("import".into());
    }
    if row.made_by_agent.as_deref().is_some_and(|a| !a.is_empty()) {
        return Value::String("ai-agent".into());
    }
    Value::Null
}

pub fn contact_chose_zone(source: &Value) -> bool {
    !matches!(source.as_str(), Some("staff" | "ai-agent" | "workflow" | "app" | "import"))
}

pub fn calendar_zone(cal: &Value, booking_zone: &str) -> String {
    cal.get("timeZone").and_then(Value::as_str).filter(|z| !z.is_empty()).unwrap_or(booking_zone).to_owned()
}

pub async fn zone_for_contact(db: &Db, place: &Place, source: &Value, booking_zone: &str, contact_id: &str, cal: &Value, now: i64) -> Result<String, Error> {
    if contact_chose_zone(source) {
        return Ok(booking_zone.to_owned());
    }
    let found = standard_values(db, place, "contact", &[contact_id.to_owned()], &["timeZone".to_owned(), "phone".to_owned()], true).await?;
    let field = |key: &str| found.get(contact_id).and_then(|c| c.get(key)).and_then(Value::as_str);
    Ok(contact_zone(field("timeZone"), field("phone"), now).unwrap_or_else(|| calendar_zone(cal, booking_zone)))
}

pub async fn row_zone_for_contact(db: &Db, place: &Place, row: &BookingRow, cal: &Value, now: i64) -> Result<String, Error> {
    zone_for_contact(db, place, &source_of(row), &row.time_zone, &row.contact_id, cal, now).await
}

fn iso(at: Option<i64>) -> Value {
    at.map_or(Value::Null, |ms| Value::String(iso_ms(ms)))
}

pub fn manage_link(id: &str, public_token: Option<&str>) -> String {
    match public_token {
        None => String::new(),
        Some(token) => format!("/book/manage/{id}/{token}"),
    }
}

pub async fn visit_manage_link(db: &Db, place: &Place, row: &BookingRow) -> Result<String, Error> {
    match &row.visit_id {
        Some(visit) if *visit != row.id => {
            let found = rows(db, "SELECT id, public_token FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(visit)]).await?;
            Ok(match found.first() {
                Some(first) => manage_link(&first.string("id"), first.str("public_token").as_deref()),
                None => manage_link(&row.id, row.public_token.as_deref()),
            })
        }
        _ => Ok(manage_link(&row.id, row.public_token.as_deref())),
    }
}

pub async fn keep_link(db: &Db, booking_id: &str) -> Result<(), Error> {
    db.query("SELECT calendars_booking_link_lasts($1::uuid)", &[text(booking_id)]).await?;
    Ok(())
}

static BOOK_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(^|[\s("'<>])(/book/[^\s)"'<>]+)"#).expect("book path pattern"));

pub fn with_booking_links(origin: Option<&str>, text: &str) -> String {
    match origin {
        None => text.to_owned(),
        Some(origin) => BOOK_PATH.replace_all(text, |c: &regex::Captures| format!("{}{origin}{}", &c[1], &c[2])).into_owned(),
    }
}

static CRLF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\r\n?").expect("line end pattern"));
static BLANK_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n[ \t]*\n").expect("blank line pattern"));

pub fn email_html(text: &str, manage_url: Option<&str>) -> String {
    let normal = CRLF.replace_all(text, "\n");
    let paragraphs = BLANK_LINE
        .split(&normal)
        .map(madops_base::shared::js::trim)
        .filter(|block| !block.is_empty())
        .map(|block| format!("<p>{}</p>", escape_html(block).replace('\n', "<br>")))
        .collect::<Vec<_>>()
        .join("\n");
    let Some(manage_url) = manage_url.filter(|u| !u.is_empty()) else { return paragraphs };
    let url = escape_html(manage_url);
    if url.is_empty() {
        return paragraphs;
    }
    paragraphs.replace(&url, &format!("<a href=\"{url}\">{url}</a>"))
}

pub fn booking_out_at(origin: Option<&str>, row: &BookingRow, note_ids: &[String]) -> Value {
    let mut out = booking_out(row, note_ids);
    if let (Some(origin), Some(Value::Object(service))) = (origin, out.get_mut("selfService")) {
        let link = service.get("link").and_then(Value::as_str).unwrap_or("").to_owned();
        service.insert("link".into(), Value::String(format!("{origin}{link}")));
    }
    out
}

pub fn booking_out(row: &BookingRow, note_ids: &[String]) -> Value {
    let booked_as = match &row.booked_as {
        Value::Object(b) => json!({ "firstName": b.get("firstName"), "lastName": b.get("lastName") }),
        _ => Value::Null,
    };
    json!({
        "id": row.id,
        "calendarId": row.calendar_id,
        "contactId": row.contact_id,
        "title": row.title,
        "bookedAs": booked_as,
        "status": row.status,
        "start": iso_ms(row.start_at),
        "end": iso_ms(row.end_at),
        "timeZone": row.time_zone,
        "seats": row.seats,
        "guests": row.guests,
        "userIds": row.user_ids,
        "resourceIds": row.resource_ids,
        "series": if row.recurrence.is_some() { json!({ "id": row.id, "originalDate": null }) } else { Value::Null },
        "holdExpiresAt": iso(row.hold_expires_at),
        "payment": row.payment,
        "location": row.location,
        "lines": row.lines,
        "total": row.total,
        "reminders": row.reminders,
        "noteIds": note_ids,
        "answers": row.answers,
        "imported": row.imported,
        "outsideEventId": row.outside_event_id,
        "source": source_of(row),
        "reschedules": row.reschedules.unwrap_or(0),
        "opportunityId": row.opportunity_id,
        "selfService": match &row.public_token {
            None => Value::Null,
            Some(token) => json!({ "token": token, "link": manage_link(&row.id, Some(token)) }),
        },
        "createdAt": iso_ms(row.created_at),
        "cancelledAt": iso(row.cancelled_at),
    })
}

pub fn occurrences_out(row: &BookingRow) -> Result<Vec<Value>, Error> {
    if row.recurrence.is_none() {
        return Ok(Vec::new());
    }
    Ok(occurrences_read(&row.occurrence_source(), None)?
        .into_iter()
        .map(|o| json!({ "originalDate": o.original_date.unwrap_or_default(), "state": o.state, "start": iso_ms(o.start), "end": iso_ms(o.end), "status": o.status }))
        .collect())
}

pub fn occurrence_out(out: &Value, occurrence: &OccurrenceRead) -> Value {
    let mut next = out.clone();
    if let Value::Object(map) = &mut next {
        map.insert("status".into(), Value::String(occurrence.status.clone()));
        map.insert("start".into(), Value::String(iso_ms(occurrence.start)));
        map.insert("end".into(), Value::String(iso_ms(occurrence.end)));
        map.insert("reschedules".into(), json!(occurrence.reschedules));
        let id = map.get("id").cloned().unwrap_or(Value::Null);
        map.insert("series".into(), json!({ "id": id, "originalDate": occurrence.original_date, "index": occurrence.index, "count": occurrence.count }));
    }
    next
}

pub fn booking_state(row: &BookingRow) -> Result<Value, Error> {
    let Value::Object(mut state) = booking_out(row, &[]) else { return Ok(Value::Null) };
    state.insert("occurrences".into(), Value::Array(occurrences_out(row)?));
    if row.recurrence.is_some() {
        state.insert("rule".into(), row.recurrence_raw.clone());
        state.insert("exceptions".into(), row.exceptions_raw.clone());
    }
    if !row.notices.is_null() {
        state.insert("notices".into(), row.notices.clone());
    }
    state.shift_remove("selfService");
    state.shift_remove("opportunityId");
    Ok(Value::Object(state))
}

pub fn log_booking(ctx: &Ctx, before: Option<&Versioned>, after: &Versioned) -> Result<(), Error> {
    let before_state = match before {
        Some(b) => Some(json_object(&booking_state(&b.row)?)),
        None => None,
    };
    ctx.activity.change(ChangeLine::new(BOOKING_KIND, after.row.id.clone(), before_state, Some(json_object(&booking_state(&after.row)?)), before.map(|b| b.version), after.version));
    booking_saved(ctx, before.map(|b| &b.row), &after.row)
}

pub fn counted_start(row: &BookingRow) -> i64 {
    row.start_at
}

pub fn booking_facts(row: &BookingRow) -> Result<Vec<(String, Value)>, Error> {
    let shared = |out: &mut Map<String, Value>| {
        out.insert("bookedAt".into(), Value::String(iso_ms(row.created_at)));
        out.insert("contactId".into(), Value::String(row.contact_id.clone()));
        out.insert("calendarId".into(), Value::String(row.calendar_id.clone()));
        out.insert("userId".into(), row.user_ids.first().map_or(Value::Null, |u| Value::String(u.clone())));
        out.insert("userIds".into(), json!(row.user_ids));
        out.insert("source".into(), source_of(row));
    };
    if row.recurrence.is_none() || !row.occurrence_facts {
        let mut data = Map::new();
        data.insert("bookingId".into(), Value::String(row.id.clone()));
        shared(&mut data);
        data.insert("startsAt".into(), Value::String(iso_ms(counted_start(row))));
        data.insert("status".into(), Value::String(row.status.clone()));
        data.insert("reschedules".into(), json!(row.reschedules.unwrap_or(0)));
        return Ok(vec![(row.id.clone(), Value::Object(data))]);
    }
    Ok(occurrences_read(&row.occurrence_source(), None)?
        .into_iter()
        .map(|o| {
            let id = format!("{}:{}", row.id, o.original_date.clone().unwrap_or_default());
            let mut data = Map::new();
            data.insert("bookingId".into(), Value::String(id.clone()));
            data.insert("seriesId".into(), Value::String(row.id.clone()));
            data.insert("occurrenceDate".into(), o.original_date.clone().map_or(Value::Null, Value::String));
            shared(&mut data);
            data.insert("startsAt".into(), Value::String(iso_ms(o.start)));
            data.insert("status".into(), Value::String(o.status.clone()));
            data.insert("reschedules".into(), json!(o.reschedules));
            (id, Value::Object(data))
        })
        .collect())
}

fn saved_event(ctx: &Ctx, row: &BookingRow, data: Value) {
    let mut event = BusinessEventInput::new("calendars.booking.saved", json_object(&data));
    event.record_kind = Some(BOOKING_KIND.into());
    event.record_id = Some(row.id.clone());
    ctx.activity.event(event);
}

fn with_status_null(data: &Value) -> Value {
    let mut out = data.clone();
    if let Value::Object(map) = &mut out {
        map.insert("status".into(), Value::Null);
    }
    out
}

pub fn booking_withdrawn(ctx: &Ctx, row: &BookingRow) -> Result<(), Error> {
    for (_, data) in booking_facts(row)? {
        saved_event(ctx, row, with_status_null(&data));
    }
    Ok(())
}

pub fn booking_saved(ctx: &Ctx, before: Option<&BookingRow>, row: &BookingRow) -> Result<(), Error> {
    let now = booking_facts(row)?;
    if row.recurrence.is_none() {
        for (_, data) in now {
            saved_event(ctx, row, data);
        }
        return Ok(());
    }
    let was = match before {
        None => Vec::new(),
        Some(b) => booking_facts(b)?,
    };
    for (id, data) in &now {
        let had = was.iter().find(|(w, _)| w == id).map(|(_, d)| d);
        if had.is_none_or(|h| !same_value(h, data)) {
            saved_event(ctx, row, data.clone());
        }
    }
    for (id, data) in &was {
        if !now.iter().any(|(n, _)| n == id) {
            saved_event(ctx, row, with_status_null(data));
        }
    }
    Ok(())
}

pub async fn keep_occurrence_facts(db: &Db, place: &Place, mut row: BookingRow) -> Result<BookingRow, Error> {
    if row.recurrence.is_none() || row.occurrence_facts {
        return Ok(row);
    }
    db.execute(&format!("UPDATE bookings SET {FACTS_PER_OCCURRENCE} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"), &[text(&place.sub_account_id), text(&place.account_id), text(&row.id)]).await?;
    row.occurrence_facts = true;
    Ok(row)
}

pub async fn follow_booking_merge(ctx: Ctx, place: Place, merge: RecordMerge) -> Result<(), Error> {
    if merge.kind != "contact" {
        return Ok(());
    }
    let db = madops_base::record::db_of(&ctx)?;
    let found = rows(db, "SELECT id FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 ORDER BY id", &[text(&place.sub_account_id), text(&place.account_id), text(&merge.merged_id)]).await?;
    let ids: Vec<String> = found.iter().map(|r| r.string("id")).collect();
    if ids.is_empty() {
        return Ok(());
    }
    let versions = lock_records(db, &place, &ids).await?;
    let before = load_bookings(db, &place, &ids).await?;
    db.execute(
        &format!("UPDATE bookings SET contact_id = $4, {FACTS_PER_OCCURRENCE} WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])"),
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids), text(&merge.kept_id)],
    )
    .await?;
    let bumped = rows(
        db,
        "UPDATE records SET version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) RETURNING id, version",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
    )
    .await?;
    let after = load_bookings(db, &place, &ids).await?;
    for row in before {
        let Some(moved) = after.iter().find(|r| r.id == row.id) else { continue };
        let version = versions.get(&row.id).copied().unwrap_or(1);
        let bumped_to = bumped.iter().find(|b| b.string("id") == row.id).and_then(|b| b.str("version")).and_then(|v| v.parse::<i64>().ok()).unwrap_or(version + 1);
        log_booking(&ctx, Some(&Versioned { row, version }), &Versioned { row: moved.clone(), version: bumped_to })?;
    }
    Ok(())
}

pub struct RenderValues<'a> {
    pub first_name: &'a str,
    pub at: i64,
    pub time_zone: &'a str,
    pub calendar: &'a str,
    pub location: &'a str,
    pub link: &'a str,
    pub manage_link: Option<&'a str>,
    pub with_year: bool,
    pub locale: Option<&'a str>,
}

pub fn render(body: &str, values: &RenderValues) -> String {
    let start = spoken_for(values.at, values.time_zone, values.with_year, values.locale);
    let contact = json!({ "firstName": values.first_name });
    let value = |field: &str, _spot: &MergeSpot| -> Option<String> {
        match field {
            "booking.start" => Some(start.clone()),
            "booking.calendar" => Some(values.calendar.to_owned()),
            "booking.location" => Some(values.location.to_owned()),
            "booking.link" => Some(values.link.to_owned()),
            "booking.manageLink" => Some(values.manage_link.unwrap_or("").to_owned()),
            _ => contact_merge_text(Some(&contact), field, None, None).flatten(),
        }
    };
    fill_merge_fields(body, &value, MergeSpot::default())
}

pub struct ReminderRun {
    pub runs: Option<i64>,
    pub detail: Option<String>,
}

pub fn reminder_run(window: &Value, zone: &str, at: i64, start: i64) -> ReminderRun {
    let opens = match window {
        Value::Object(w) => {
            let opens = w.get("opens").and_then(Value::as_str).unwrap_or("");
            let closes = w.get("closes").and_then(Value::as_str).unwrap_or("");
            shut_until(Some(OpenHours { opens, closes }), &HashSet::new(), zone, at, None)
        }
        _ => None,
    };
    let window_opens = window.get("opens").and_then(Value::as_str).unwrap_or("");
    match opens {
        None => ReminderRun { runs: Some(at), detail: None },
        Some(o) if o >= start => ReminderRun { runs: None, detail: Some(format!("Dropped: the send window opens at {window_opens} in {zone}, after the start of the booking.")) },
        Some(o) => ReminderRun { runs: Some(o), detail: Some(format!("Moved into the send window, which opens at {window_opens} in {zone}.")) },
    }
}

pub struct ReminderContext<'a> {
    pub first_name: &'a str,
    pub location: &'a str,
    pub link: &'a str,
    pub manage_link: Option<&'a str>,
    pub recipient_zone: Option<&'a str>,
    pub reading_zone: &'a str,
    pub locale: Option<&'a str>,
    pub now: i64,
}

pub fn reminders_for(cal: &Value, occurrences: &[Occurrence], zone: &str, ctx: &ReminderContext) -> Vec<Value> {
    let mut out = Vec::new();
    let rules = cal.get("reminders").and_then(Value::as_array).cloned().unwrap_or_default();
    let window = cal.get("reminderWindow").cloned().unwrap_or(Value::Null);
    let name = cal.get("name").and_then(Value::as_str).unwrap_or("");
    for o in occurrences {
        if o.state == "cancelled" {
            continue;
        }
        for rule in &rules {
            let minutes = rule.get("minutesBefore").and_then(Value::as_f64).unwrap_or(0.0) as i64;
            let due = o.start - minutes * MINUTE;
            let run = reminder_run(&window, ctx.recipient_zone.unwrap_or(zone), due, o.start);
            let text = render(
                rule.get("body").and_then(Value::as_str).unwrap_or(""),
                &RenderValues {
                    first_name: ctx.first_name,
                    at: o.start,
                    time_zone: ctx.reading_zone,
                    calendar: name,
                    location: ctx.location,
                    link: ctx.link,
                    manage_link: ctx.manage_link,
                    with_year: false,
                    locale: ctx.locale,
                },
            );
            out.push(json!({
                "id": new_id(),
                "offsetMinutes": rule.get("minutesBefore"),
                "channel": rule.get("channel"),
                "dueAt": iso_ms(due),
                "runsAt": iso(run.runs),
                "status": if run.runs.is_none() { "dropped" } else { "queued" },
                "detail": run.detail,
                "text": text,
                "timeZone": ctx.reading_zone,
            }));
        }
    }
    drop_passed(&out, ctx.now, "Dropped: its time had passed when the appointment was booked.")
}

pub fn drop_passed(reminders: &[Value], now: i64, why: &str) -> Vec<Value> {
    reminders
        .iter()
        .map(|r| {
            let queued = r.get("status").and_then(Value::as_str) == Some("queued");
            let runs = r.get("runsAt").and_then(Value::as_str).and_then(madops_base::js::date_parse);
            if queued && runs.is_some_and(|at| at <= now) {
                let mut next = r.clone();
                if let Value::Object(map) = &mut next {
                    map.insert("status".into(), Value::String("dropped".into()));
                    map.insert("runsAt".into(), Value::Null);
                    map.insert("detail".into(), Value::String(why.to_owned()));
                }
                next
            } else {
                r.clone()
            }
        })
        .collect()
}

pub const REMINDER_DUE: &str = "calendars.reminder.due";

fn reminder_key(booking_id: &str, reminder_id: Option<&str>) -> String {
    format!("calendar-reminder:{booking_id}:{}", reminder_id.unwrap_or("%"))
}

pub struct ReminderEvents<'a> {
    pub id: &'a str,
    pub status: &'a str,
    pub reminders: &'a Value,
    pub payment: Option<&'a Value>,
    pub start_at: Option<i64>,
}

pub async fn keep_reminder_events(db: &Db, row: &ReminderEvents<'_>, now: i64) -> Result<(), Error> {
    cancel_events(db, &reminder_key(row.id, None)).await?;
    if let (Some(payment), Some(start_at)) = (row.payment, row.start_at) {
        keep_rest_event(db, row.id, row.status, payment, start_at, now).await?;
    }
    if row.status == "cancelled" {
        return Ok(());
    }
    for r in row.reminders.as_array().into_iter().flatten() {
        let Some(runs_at) = r.get("runsAt").and_then(Value::as_str) else { continue };
        if r.get("status").and_then(Value::as_str) != Some("queued") {
            continue;
        }
        let reminder_id = r.get("id").and_then(Value::as_str);
        let input = ScheduledEventInput {
            record_kind: Some(BOOKING_KIND.into()),
            record_id: Some(row.id.to_owned()),
            data: Some(Map::new()),
            now: Some(now),
            ..ScheduledEventInput::new(reminder_key(row.id, reminder_id), REMINDER_DUE, runs_at.to_owned())
        };
        schedule_event(db, &input).await?;
    }
    Ok(())
}

pub async fn keep_row_events(db: &Db, row: &BookingRow, now: i64) -> Result<(), Error> {
    keep_reminder_events(db, &ReminderEvents { id: &row.id, status: &row.status, reminders: &row.reminders, payment: Some(&row.payment), start_at: Some(row.start_at) }, now).await
}

pub const REST_DUE: &str = "calendars.booking.rest-due";

async fn keep_rest_event(db: &Db, id: &str, status: &str, payment: &Value, start_at: i64, now: i64) -> Result<(), Error> {
    let key = format!("calendar-rest:{id}");
    cancel_events(db, &key).await?;
    let hours = payment.get("restHoursBefore").and_then(Value::as_f64);
    let failed = payment.get("restFailedAt").is_some_and(madops_base::js::truthy);
    let due = payment.get("due").and_then(|d| d.get("amountMicros")).and_then(Value::as_f64).unwrap_or(0.0);
    let paid_null = payment.get("paid") == Some(&Value::Null);
    let Some(hours) = hours else { return Ok(()) };
    if failed || status == "cancelled" || status == "held" || due <= 0.0 || paid_null {
        return Ok(());
    }
    let at = now.max(start_at - (hours * 3_600_000.0) as i64);
    let input = ScheduledEventInput {
        record_kind: Some(BOOKING_KIND.into()),
        record_id: Some(id.to_owned()),
        data: Some(Map::new()),
        now: Some(now),
        ..ScheduledEventInput::new(key, REST_DUE, iso_ms(at))
    };
    schedule_event(db, &input).await
}

pub async fn save_reminders(db: &Db, place: &Place, row: &BookingRow, reminders: &[Value]) -> Result<Versioned, Error> {
    let written = db
        .execute(
            &format!("UPDATE bookings SET reminders = $4::jsonb, {FACTS_PER_OCCURRENCE} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND ($5::boolean OR erased_at IS NULL)"),
            &[text(&place.sub_account_id), text(&place.account_id), text(&row.id), Param::json(&Value::Array(reminders.to_vec())), Param::from(row.erased_at.is_some())],
        )
        .await?;
    if written == 0 {
        return Err(not_found().into());
    }
    let bumped = one(db, "UPDATE records SET version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version", &[text(&place.sub_account_id), text(&place.account_id), text(&row.id)]).await?;
    let Some(saved) = load_booking(db, place, &row.id).await? else { return Err(not_found().into()) };
    Ok(Versioned { row: saved, version: bumped.and_then(|b| b.str("version")).and_then(|v| v.parse().ok()).unwrap_or(1) })
}

pub fn remove_reminders(reminders: &[Value], starts: Option<&[i64]>, why: &str) -> Vec<Value> {
    reminders
        .iter()
        .map(|r| {
            let status = r.get("status").and_then(Value::as_str).unwrap_or("");
            if status != "queued" && status != "dropped" {
                return r.clone();
            }
            let due = r.get("dueAt").and_then(Value::as_str).and_then(madops_base::js::date_parse).unwrap_or(0);
            let offset = r.get("offsetMinutes").and_then(Value::as_f64).unwrap_or(0.0) as i64;
            let start = due + offset * MINUTE;
            if starts.is_some_and(|s| !s.contains(&start)) {
                return r.clone();
            }
            let mut next = r.clone();
            if let Value::Object(map) = &mut next {
                map.insert("status".into(), Value::String("removed".into()));
                map.insert("runsAt".into(), Value::Null);
                map.insert("detail".into(), Value::String(why.to_owned()));
            }
            next
        })
        .collect()
}

pub fn series_end(occurrences: &[Occurrence]) -> Option<i64> {
    occurrences.iter().map(|o| o.end).max()
}

pub struct SeriesSpan {
    pub start_at: i64,
    pub end_at: i64,
    pub series_end_at: Option<i64>,
}

pub fn series_span(occurrences: &[Occurrence], start_at: i64, end_at: i64) -> SeriesSpan {
    let mut sorted: Vec<&Occurrence> = occurrences.iter().collect();
    sorted.sort_by_key(|o| o.start);
    let earliest = sorted.first();
    SeriesSpan {
        start_at: earliest.map_or(start_at, |o| o.start),
        end_at: earliest.map_or(end_at, |o| o.end),
        series_end_at: series_end(occurrences),
    }
}
