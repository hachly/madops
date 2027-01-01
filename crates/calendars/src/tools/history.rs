// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::kit::new_bearer;
use madops_base::record::state::{find_records, lock_records};
use madops_base::record::util::invalid;
use madops_base::record::{db_of, not_found, one, place_of, rows, text};
use madops_base::db::Param;
use madops_base::tool::{Tool, handler};
use madops_base::z::{self, bounded_offset_instant};
use serde_json::{Value, json};

use crate::availability::Team;
use crate::booking::{Versioned, booking_out_at, load_booking, load_bookings, log_booking, reminders_follow_booking, remove_reminders};
use crate::defs;
use crate::schemas::{booking, id};
use crate::store::{Find, get_object, kinds};
use crate::tools::bookings::{NewBooking, Token, insert_booking, no_payment, update_booking};
use crate::tools::common::{booking_view, str_of};

const PAST_STATUSES: [&str; 5] = ["booked", "confirmed", "showed", "no-show", "cancelled"];

const CHANGED_HERE: &str = "SELECT 1 AS here FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
      WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.record_id = $3 AND l.before IS NOT NULL AND e.principal_kind <> 'import'
        AND (l.before ->> 'status', l.before ->> 'start', l.before ->> 'end') IS DISTINCT FROM (l.after ->> 'status', l.after ->> 'start', l.after ->> 'end') LIMIT 1";

async fn follow(input: &Value, ctx: &Ctx, id: &str) -> Result<Option<Value>, Error> {
    let view = &booking_view(ctx).await?;
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let version = lock_records(db, &place, &[id.to_owned()]).await?.get(id).copied();
    let row = load_booking(db, &place, id).await?.filter(|row| row.imported && row.erased_at.is_none());
    let (Some(version), Some(row)) = (version, row) else { return Err(not_found().into()) };
    let mut next = row.clone();
    next.start_at = str_of(input, "startsAt").and_then(date_parse).unwrap_or(row.start_at);
    next.end_at = str_of(input, "endsAt").and_then(date_parse).unwrap_or(next.start_at + row.end_at - row.start_at);
    next.status = str_of(input, "status").unwrap_or(&row.status).to_owned();
    if next.end_at <= next.start_at {
        return Err(invalid("endsAt", "A booking ends after it starts.").into());
    }
    let moved = (next.start_at, next.end_at, &next.status) != (row.start_at, row.end_at, &row.status);
    if moved && one(db, CHANGED_HERE, &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?.is_some() {
        return Err(invalid("startsAt", "Its time or status was changed here, so it stays as it is here.").into());
    }
    if row.status == "cancelled" && next.status != "cancelled" {
        return Ok(None);
    }
    if next.user_ids.is_empty() {
        next.user_ids = users_in(input);
    }
    if !moved && next.user_ids == row.user_ids {
        return Ok(Some(kept(ctx, booking_out_at(view, &row, &[]))));
    }
    if next.status != row.status {
        next.cancelled_at = (next.status == "cancelled").then(|| ctx.now());
    }
    if next.status == "cancelled" {
        next.reminders = Value::Array(remove_reminders(&row.reminder_list(), None, "The booking was cancelled."));
    }
    let saved = update_booking(db, &place, &next, ctx.now()).await?;
    db.execute("UPDATE bookings SET synced_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
    if moved && !saved.row.reminder_list().is_empty() {
        reminders_follow_booking(db, id, ctx.now()).await?;
    }
    log_booking(ctx, Some(&Versioned { row, version }), &saved)?;
    Ok(Some(booking_out_at(view, &saved.row, &[])))
}

fn users_in(input: &Value) -> Vec<String> {
    input.get("userIds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

async fn add(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if let Some(id) = str_of(&input, "id")
        && let Some(followed) = follow(&input, &ctx, id).await?
    {
        return Ok(followed);
    }
    let view = &booking_view(&ctx).await?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let external_id = str_of(&input, "externalId").unwrap_or("").to_owned();
    let done = one(
        db,
        "SELECT id FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND import_key = $3 AND status <> 'cancelled' FOR UPDATE",
        &[text(&place.sub_account_id), text(&place.account_id), text(&external_id)],
    )
    .await?;
    if let Some(done) = done {
        if let Some(row) = load_booking(db, &place, &done.string("id")).await? {
            return Ok(kept(&ctx, booking_out_at(view, &row, &[])));
        }
    }
    let cal = get_object(db, &place, kinds::CALENDAR, str_of(&input, "calendarId").unwrap_or(""), Find::default()).await?;
    let contact_id = str_of(&input, "contactId").unwrap_or("").to_owned();
    let contact = find_records(db, &place, std::slice::from_ref(&contact_id), false).await?;
    if contact.get(&contact_id).is_none_or(|c| c.kind != "contact") {
        return Err(not_found().into());
    }
    let start = date_parse(str_of(&input, "startsAt").unwrap_or("")).unwrap_or(0);
    let end = match str_of(&input, "endsAt") {
        None => start + (cal.data.get("durationMinutes").and_then(Value::as_f64).unwrap_or(0.0) * 60_000.0) as i64,
        Some(ends) => date_parse(ends).unwrap_or(0),
    };
    if end <= start {
        return Err(invalid("endsAt", "A booking ends after it starts.").into());
    }
    let answers = match str_of(&input, "title") {
        None => json!({}),
        Some(title) => json!({ "title": title }),
    };
    let row = insert_booking(
        db,
        &place,
        NewBooking {
            id: new_id(),
            calendar_id: cal.id.clone(),
            contact_id,
            status: str_of(&input, "status").unwrap_or("booked"),
            start,
            end,
            zone: str_of(&cal.data, "timeZone").unwrap_or("").to_owned(),
            seats: 1,
            guests: Vec::new(),
            team: Team { user_ids: users_in(&input), resource_ids: Vec::new() },
            cal: &cal.data,
            rule: None,
            series_end: None,
            hold_expires_at: None,
            payment: no_payment(),
            location: json!({ "kind": "none", "videoUrl": null, "phone": null, "address": null }),
            lines: Vec::new(),
            total: Value::Null,
            reminders: Vec::new(),
            answers,
            link_id: None,
            visit_id: None,
            token: Token { value: new_bearer(), expires_at: None },
            import_key: Some(external_id),
            source: None,
            title: None,
            booked_as: Value::Null,
            booked_for: None,
            quiet: false,
        },
        ctx.now(),
    )
    .await?;
    let saved = Versioned { row, version: 1 };
    log_booking(&ctx, None, &saved)?;
    Ok(booking_out_at(view, &saved.row, &[]))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut ids: Vec<String> = Vec::new();
    for id in input.get("ids").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        if !ids.iter().any(|i| i == id) {
            ids.push(id.to_owned());
        }
    }
    let found = rows(
        db,
        "SELECT id FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND imported ORDER BY id FOR UPDATE",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
    )
    .await?;
    if found.len() != ids.len() {
        return Err(not_found().into());
    }
    let versions = lock_records(db, &place, &ids).await?;
    for row in load_bookings(db, &place, &ids).await? {
        if row.status == "cancelled" {
            continue;
        }
        let now = ctx.now();
        let mut next = row.clone();
        next.status = "cancelled".to_owned();
        next.cancelled_at = Some(now);
        let saved = update_booking(db, &place, &next, now).await?;
        let version = versions.get(&row.id).copied().unwrap_or(1);
        log_booking(&ctx, Some(&Versioned { row, version }), &saved)?;
    }
    Ok(json!({ "removed": found.iter().map(|b| b.string("id")).collect::<Vec<_>>() }))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            input: z::object([
                ("id", id().optional()),
                ("calendarId", id()),
                ("contactId", id()),
                ("startsAt", bounded_offset_instant()),
                ("endsAt", bounded_offset_instant().optional()),
                ("title", z::string().trim().min(1).max(200).optional()),
                ("status", z::enumeration(&PAST_STATUSES).optional()),
                ("userIds", z::array(id()).max(1).optional()),
                ("externalId", z::string().trim().min(1).max(200)),
            ]),
            output: booking(),
            handler: handler(add),
            ..defs::calendars_history_add()
        },
        Tool {
            input: z::object([("ids", z::array(id()).min(1).max(500))]),
            output: z::object([("removed", z::array(id()))]),
            handler: handler(remove),
            ..defs::calendars_history_remove()
        },
    ]
}
