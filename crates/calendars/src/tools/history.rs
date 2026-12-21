// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::record::state::{find_records, lock_records};
use madops_base::record::util::invalid;
use madops_base::record::{db_of, not_found, one, place_of, rows, text};
use madops_base::db::Param;
use madops_base::tool::{Tool, handler};
use madops_base::z::{self, bounded_offset_instant};
use rand::RngExt;
use serde_json::{Value, json};

use crate::availability::Team;
use crate::booking::{Versioned, booking_out_at, load_booking, load_bookings, log_booking};
use crate::defs;
use crate::schemas::{booking, id};
use crate::store::{Find, get_object, kinds};
use crate::tools::bookings::{NewBooking, Token, insert_booking, no_payment, update_booking};
use crate::tools::common::{booking_origin, str_of};

const PAST_STATUSES: [&str; 5] = ["booked", "confirmed", "showed", "no-show", "cancelled"];

async fn add(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let origin = booking_origin(&ctx).await?;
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
            return Ok(kept(&ctx, booking_out_at(origin.as_deref(), &row, &[])));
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
    let mut bytes = [0u8; 24];
    rand::rng().fill(&mut bytes[..]);
    let value = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, bytes);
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
            team: Team { user_ids: Vec::new(), resource_ids: Vec::new() },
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
            token: Token { value, expires_at: None },
            import_key: Some(external_id),
            source: None,
            title: None,
            booked_as: Value::Null,
        },
        ctx.now(),
    )
    .await?;
    let saved = Versioned { row, version: 1 };
    log_booking(&ctx, None, &saved)?;
    Ok(booking_out_at(origin.as_deref(), &saved.row, &[]))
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
                ("calendarId", id()),
                ("contactId", id()),
                ("startsAt", bounded_offset_instant()),
                ("endsAt", bounded_offset_instant().optional()),
                ("title", z::string().trim().min(1).max(200).optional()),
                ("status", z::enumeration(&PAST_STATUSES).optional()),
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
