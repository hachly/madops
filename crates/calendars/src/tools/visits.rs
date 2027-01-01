// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::iso_ms;
use madops_base::record::{db_of, invalid, place_of, rows, text};
use serde_json::{Value, json};

use crate::availability::{OccurrenceRead, is_class, live, occurrences_read};
use crate::booking::{BOOKING_COLUMNS, BookingRow};
use crate::store::{Find, Obj, get_object, kinds};
use crate::tools::bookings::visit_stays;
use crate::tools::common::self_service;

pub const VISITS_APPLY: &str = "memberships.visits.apply";

pub struct Seat<'a> {
    pub booking_id: &'a str,
    pub contact_id: &'a str,
    pub seats: i64,
}

pub type Class = (Option<String>, i64);

async fn covered_elsewhere(ctx: &Ctx, cal: &Obj, seat: &Seat<'_>, classes: &[Class]) -> Result<Vec<i64>, Error> {
    let place = place_of(&ctx.tenant)?;
    let (from, to) = (classes.iter().map(|c| c.1).min().unwrap_or(0), classes.iter().map(|c| c.1).max().unwrap_or(0));
    let found = rows(
        db_of(ctx)?,
        &format!("SELECT {BOOKING_COLUMNS} FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND calendar_id = $3 AND contact_id = $4 AND id <> $5 AND start_at <= $7 AND coalesce(series_end_at, end_at) > $6 AND (payment->'visit' = 'true' OR payment ? 'visitDates') AND {}", live()),
        &[text(&place.sub_account_id), text(&place.account_id), text(&cal.id), text(seat.contact_id), text(seat.booking_id), text(&iso_ms(from)), text(&iso_ms(to))],
    )
    .await?;
    let mut out = Vec::new();
    for row in found.iter().map(BookingRow::from_row) {
        out.extend(occurrences_read(&row.occurrence_source(), None)?.iter().filter(|o| !o.cancelled && paid_by_visit(&row, o.original_date.as_deref())).map(|o| o.start));
    }
    Ok(out)
}

struct Applied {
    covered: Vec<Class>,
    back: u64,
    left: Value,
    until: Value,
}

async fn apply(ctx: &Ctx, what: &str, cal: &Obj, seat: &Seat<'_>, classes: Vec<Class>, always: bool) -> Result<Applied, Error> {
    let mut done = Applied { covered: Vec::new(), back: 0, left: Value::Null, until: Value::Null };
    if classes.is_empty() {
        return Ok(done);
    }
    let again = if what == "give-back" { Vec::new() } else { covered_elsewhere(ctx, cal, seat, &classes).await? };
    let input = json!({
        "do": what,
        "bookingId": seat.booking_id,
        "contactId": seat.contact_id,
        "calendarId": cal.id,
        "classes": classes.iter().map(|(date, start)| json!({ "date": date, "start": iso_ms(*start), "again": again.contains(start) })).collect::<Vec<_>>(),
        "seats": seat.seats.max(1),
        "class": is_class(&cal.data),
        "always": always,
    });
    match ctx.tools().call(VISITS_APPLY, input).await?.into_result() {
        Ok(out) => {
            let covered: Vec<usize> = out["covered"].as_array().into_iter().flatten().filter_map(|i| i.as_u64().map(|i| i as usize)).collect();
            done = Applied { covered: classes.into_iter().enumerate().filter(|(i, _)| covered.contains(i)).map(|(_, c)| c).collect(), back: out["back"].as_u64().unwrap_or(0), left: out["left"].clone(), until: out["until"].clone() };
            Ok(done)
        }
        Err(error) if error.code == ErrorCode::UnknownTool => Ok(done),
        Err(error) => Err(error.into()),
    }
}

pub async fn left_for(ctx: &Ctx, cal: &Obj, contact_id: &str) -> Result<Value, Error> {
    let found = ctx.tools().call("memberships.visits.list", json!({ "contactIds": [contact_id] })).await?;
    let packs = found.data().and_then(|d| d["balances"][0]["packs"].as_array().cloned()).unwrap_or_default();
    let ours = |ids: &Value| ids.as_array().is_some_and(|ids| if ids.is_empty() { is_class(&cal.data) } else { ids.iter().any(|id| *id == cal.id) });
    Ok(packs.iter().filter(|p| cal.data["payment"].is_object() && ours(&p["calendarIds"])).map(|p| json!({ "left": p["left"], "from": p["from"], "until": p["until"] })).collect())
}

pub async fn reach(ctx: &Ctx, cal: &Obj, contact_id: &str, seats: i64, classes: &[Class]) -> Result<Vec<Option<String>>, Error> {
    let starts: Vec<String> = classes.iter().map(|c| iso_ms(c.1)).collect();
    let found = ctx.tools().call("memberships.visits.list", json!({ "contactIds": [contact_id], "class": { "calendarId": cal.id, "start": starts[0], "starts": starts, "seats": seats } })).await?;
    let covers = found.data().and_then(|d| d["balances"][0]["covers"].as_array().cloned()).unwrap_or_default();
    Ok(classes.iter().zip(covers).filter(|(_, covers)| *covers == true).map(|(c, _)| c.0.clone()).collect())
}

pub async fn take(ctx: &Ctx, cal: &Obj, seat: &Seat<'_>, classes: Vec<Class>, asked: bool, lines: &mut Vec<Value>) -> Result<Value, Error> {
    let priced = lines.first().is_some_and(|l| l["kind"] == "service" && l["amount"]["amountMicros"].as_f64().unwrap_or(0.0) > 0.0);
    if !asked || !priced {
        return Ok(Value::Null);
    }
    let all = classes.len();
    let done = apply(ctx, "take", cal, seat, classes, false).await?;
    if done.covered.is_empty() {
        return Ok(Value::Null);
    }
    if done.covered.len() == all {
        lines.remove(0);
    }
    let mut out = json!({ "used": seat.seats * done.covered.len() as i64, "left": done.left, "until": done.until });
    let dates: Vec<&String> = done.covered.iter().filter_map(|c| c.0.as_ref()).collect();
    if !dates.is_empty() {
        out["dates"] = json!(dates);
    }
    Ok(out)
}

pub fn paid_by_visit(row: &BookingRow, date: Option<&str>) -> bool {
    row.payment["visit"] == true || date.is_some_and(|date| row.payment["visitDates"].as_array().is_some_and(|dates| dates.iter().any(|d| d == date)))
}

pub fn in_time(ctx: &Ctx, cal: &Value, start: i64) -> bool {
    let hours = cal["selfServiceUntilHours"].as_f64().unwrap_or(0.0);
    (start - ctx.now()) as f64 >= hours * 3_600_000.0 && start > ctx.now()
}

pub async fn give_back(ctx: &Ctx, cal: &Obj, row: &BookingRow, places: i64) -> Result<u64, Error> {
    if !paid_by_visit(row, None) || !in_time(ctx, &cal.data, row.start_at) || visit_stays(row, None, row.start_at) {
        return Ok(0);
    }
    let seat = Seat { booking_id: &row.id, contact_id: &row.contact_id, seats: places };
    Ok(apply(ctx, "give-back", cal, &seat, vec![(None, row.start_at)], false).await?.back)
}

pub async fn follow(ctx: &Ctx, was: &BookingRow, now: &BookingRow, whole_class: bool) -> Result<u64, Error> {
    let paid: Vec<OccurrenceRead> = occurrences_read(&was.occurrence_source(), None)?.into_iter().filter(|o| paid_by_visit(was, o.original_date.as_deref())).collect();
    if paid.is_empty() {
        return Ok(0);
    }
    let next = occurrences_read(&now.occurrence_source(), None)?;
    let cal = get_object(db_of(ctx)?, &place_of(&ctx.tenant)?, kinds::CALENDAR, &was.calendar_id, Find { lock: false, trash: true }).await?;
    let (mut gone, mut moved) = (Vec::new(), Vec::new());
    for o in paid {
        match next.iter().find(|n| n.original_date == o.original_date && !n.cancelled) {
            None if !o.cancelled && (whole_class || in_time(ctx, &cal.data, o.start) && !visit_stays(was, o.original_date.as_deref(), o.start)) => gone.push((o.original_date, o.start)),
            Some(n) if o.start != n.start => moved.push((o.original_date, n.start)),
            _ => {}
        }
    }
    let seat = Seat { booking_id: &was.id, contact_id: &was.contact_id, seats: was.seats };
    let back = apply(ctx, "give-back", &cal, &seat, gone, whole_class).await?.back;
    let moving = moved.len();
    if apply(ctx, "move", &cal, &seat, moved, false).await?.covered.len() < moving && self_service(ctx) {
        return Err(ToolError::from(invalid("start", "Your visits do not reach that day. Pick an earlier one.")).into());
    }
    Ok(back)
}
