// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use std::collections::HashMap;
use madops_base::context::Ctx;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::iso_ms;
use madops_base::record::util::not_found;
use madops_base::record::{db_of, place_of, rows, text};
use madops_base::tool::{PublicToken, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::availability::occurrences_read;
use crate::booking::{booking_trashed, erased_among, load_booking};
use crate::defs;
use crate::schemas::{id, instant, local_date, time_zone};
use crate::store::{Find, Obj, get_object, kinds};
use crate::tools::bookings::{BOOKING_TOKEN, agent_visitor, visit_anchor, visit_rows};
use crate::tools::common::str_of;
use crate::tools::pages::page_names;

fn cut_off(hours: Option<Option<f64>>, start: i64) -> Result<Option<String>, Error> {
    match hours {
        Some(hours) => Ok(hours.map(|h| iso_ms((start as f64 - h * 3_600_000.0).trunc() as i64))),
        None => Err(Error::other("Invalid time value")),
    }
}

fn hours_of(cal: &Obj) -> Option<Option<f64>> {
    cal.data.get("selfServiceUntilHours").map(Value::as_f64)
}

async fn read(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let booking_id = str_of(&input, "id").unwrap_or("").to_owned();
    let token = str_of(&input, "token").unwrap_or("");
    let found = rows(db, "SELECT public_token FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(&booking_id)]).await?;
    let matches = found.first().and_then(|f| f.str("public_token")).as_deref() == Some(token);
    if !matches || booking_trashed(db, &place, &booking_id).await? || erased_among(db, &place, std::slice::from_ref(&booking_id)).await?.contains(&booking_id) {
        return Err(ToolError::new(ErrorCode::Unauthenticated, "This link does not open that booking.").into());
    }
    let Some(row) = load_booking(db, &place, &booking_id).await? else { return Err(not_found().into()) };
    let cal = get_object(db, &place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let hours = hours_of(&cal);
    let names = page_names(db, &place).await;
    let now = ctx.now();
    let upcoming: Vec<Value> = if row.recurrence.is_some() && row.status != "cancelled" {
        let mut list: Vec<_> = occurrences_read(&row.occurrence_source(), None)?.into_iter().filter(|o| !o.cancelled && o.end > now).collect();
        list.sort_by_key(|o| o.start);
        list.into_iter()
            .map(|o| Ok(json!({ "originalDate": o.original_date.clone().unwrap_or_default(), "start": iso_ms(o.start), "end": iso_ms(o.end), "changeUntil": cut_off(hours, o.start)? })))
            .collect::<Result<_, Error>>()?
    } else {
        Vec::new()
    };
    let next = upcoming.first();
    let visit = visit_rows(db, &place, &row).await?;
    let mut cals: HashMap<String, Obj> = HashMap::new();
    let cal_name = str_of(&cal.data, "name").map(str::to_owned);
    cals.insert(cal.id.clone(), cal);
    let mut services: Vec<Value> = Vec::new();
    let mut cut_offs: Vec<String> = Vec::new();
    for r in visit.iter().flatten() {
        let own = match cals.get(&r.calendar_id) {
            Some(own) => own.clone(),
            None => get_object(db, &place, kinds::CALENDAR, &r.calendar_id, Find { lock: false, trash: true }).await?,
        };
        let own_hours = hours_of(&own);
        services.push(json!({ "calendarId": r.calendar_id, "calendar": str_of(&own.data, "name"), "start": iso_ms(r.start_at), "end": iso_ms(r.end_at) }));
        if let Some(at) = cut_off(own_hours, r.start_at)? {
            cut_offs.push(at);
        }
        cals.insert(own.id.clone(), own);
    }
    cut_offs.sort();
    let shown = match &visit {
        None => &row,
        Some(visit) => visit_anchor(&row, visit),
    };
    let calendar = cals.get(&shown.calendar_id).and_then(|c| str_of(&c.data, "name").map(str::to_owned)).or(cal_name);
    let change_until = if !services.is_empty() {
        cut_offs.first().map(|c| json!(c)).unwrap_or(Value::Null)
    } else {
        match next {
            Some(next) => next.get("changeUntil").cloned().unwrap_or(Value::Null),
            None => json!(cut_off(hours, row.start_at)?),
        }
    };
    let location = &shown.location;
    let place_words = match str_of(location, "kind") {
        Some("address") => location.get("address").cloned().unwrap_or(Value::Null),
        Some("video") => location.get("videoUrl").cloned().unwrap_or(Value::Null),
        _ => Value::Null,
    };
    Ok(json!({
        "business": names.business,
        "country": names.country,
        "calendarId": shown.calendar_id,
        "calendar": calendar,
        "start": next.and_then(|n| n.get("start").cloned()).unwrap_or_else(|| json!(iso_ms(shown.start_at))),
        "end": next.and_then(|n| n.get("end").cloned()).unwrap_or_else(|| json!(iso_ms(shown.end_at))),
        "timeZone": shown.time_zone,
        "cancelled": shown.status == "cancelled",
        "changeUntil": change_until,
        "occurrences": upcoming,
        "visit": services,
        "where": place_words,
    }))
}

pub fn tools() -> Vec<Tool> {
    let booking_token: Arc<dyn Fn(&Value) -> Option<PublicToken> + Send + Sync> = Arc::new(|input: &Value| Some(PublicToken { kind: BOOKING_TOKEN.to_owned(), value: str_of(input, "token").unwrap_or("").to_owned() }));
    vec![Tool {
        input: z::object([("id", id()), ("token", z::string().min(1).max(200))]),
        output: z::object([
            ("business", z::string()),
            ("country", z::string().nullable()),
            ("calendarId", id()),
            ("calendar", z::string()),
            ("start", instant()),
            ("end", instant()),
            ("timeZone", time_zone()),
            ("cancelled", z::boolean()),
            ("changeUntil", instant().nullable()),
            (
                "occurrences",
                z::array(z::object([("originalDate", local_date()), ("start", instant()), ("end", instant()), ("changeUntil", instant().nullable())]))
                    .describe("A series' occurrences still to come and not cancelled, in time order; none for a single booking."),
            ),
            (
                "visit",
                z::array(z::object([("calendarId", id()), ("calendar", z::string()), ("start", instant()), ("end", instant())])).describe(
                    "A service menu visit's services still on, in time order, each with its time: a move or cancel acts on them all, keeping them back to back. None for a booking booked alone, or one its visit has nothing else still on beside.",
                ),
            ),
            ("where", z::string().nullable()),
        ]),
        visitor: agent_visitor(Vec::new(), true, booking_token),
        handler: handler(read),
        ..defs::calendars_bookings_manage_get()
    }]
}
