// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::record::country::{place_locale, user_time_zones};
use madops_base::record::hooks::{TimelineEntry, TimelineSubject};
use madops_base::record::{Place, acting_user, db_of, may_do, rows, text};
use madops_base::tool::RoleAction;

use crate::booking::{BOOKING_COLUMNS, BookingRow, visible_only};
use crate::store::kinds;
use crate::time::spoken_for;

pub const BOOKING_TIMELINE: &str = "calendars-booking";

fn booking_words(status: &str, name: &str) -> String {
    let verb = match status {
        "booked" => "Booked",
        "confirmed" => "Confirmed",
        "showed" => "Showed up for",
        "no-show" => "No-show for",
        "cancelled" => "Cancelled",
        _ => return format!("{name}: {status}"),
    };
    format!("{verb} {name}")
}

pub async fn booking_timeline(ctx: Ctx, place: Place, subject: TimelineSubject) -> Result<Vec<TimelineEntry>, Error> {
    if !subject.types.iter().any(|t| t == "appointment") || subject.record.kind != "contact" {
        return Ok(Vec::new());
    }
    if !may_do(&ctx, &place, "calendars", RoleAction::View).await? {
        return Ok(Vec::new());
    }
    let db = db_of(&ctx)?;
    let columns: Vec<String> = BOOKING_COLUMNS.split(',').map(|c| format!("b.{}", c.trim())).collect();
    let found = rows(
        db,
        &format!(
            "SELECT {}, c.data ->> 'name' AS calendar_name, CASE WHEN c.data -> 'followsBusiness' = 'true'::jsonb THEN (SELECT nullif(s.time_zone, '') FROM client_settings s WHERE s.sub_account_id = b.sub_account_id AND s.account_id = b.account_id) ELSE c.data ->> 'timeZone' END AS calendar_zone,
              coalesce(
                (SELECT max(e.at) FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
                  WHERE l.sub_account_id = b.sub_account_id AND l.account_id = b.account_id AND l.record_id = b.id AND NOT (b.imported AND l.before IS NULL)
                    AND l.after ->> 'status' = b.status AND l.before ->> 'status' IS DISTINCT FROM b.status),
                b.cancelled_at, CASE WHEN b.imported THEN b.start_at ELSE b.created_at END) AS happened_at
       FROM bookings b
       LEFT JOIN calendar_objects c ON c.sub_account_id = b.sub_account_id AND c.account_id = b.account_id AND c.kind = $4 AND c.id = b.calendar_id
      WHERE b.sub_account_id = $1 AND b.account_id = $2 AND b.contact_id = $3 AND b.status <> 'held'
        AND NOT EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = b.sub_account_id AND r.account_id = b.account_id AND r.kind = 'booking' AND r.id = b.id AND r.deleted_at IS NOT NULL)
      ORDER BY happened_at DESC, b.id DESC LIMIT 200",
            columns.join(", ")
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(&subject.record.id), text(kinds::CALENDAR)],
    )
    .await?;
    let locale = place_locale(db, &place).await?;
    let own_zone = match acting_user(&ctx.tenant) {
        Some(user) => user_time_zones(db, &place.account_id, std::slice::from_ref(&user)).await?.remove(&user),
        None => None,
    };
    let mut told: HashMap<String, (String, String)> = found
        .iter()
        .map(|r| {
            let name = r.str("calendar_name").unwrap_or_else(|| "a Calendar".to_owned());
            let zone = own_zone.clone().or_else(|| r.str("calendar_zone")).unwrap_or_else(|| r.string("time_zone"));
            let when = spoken_for(r.ms("start_at").unwrap_or(0), &zone, true, locale.as_deref(), None);
            (r.string("id"), (iso_ms(r.ms("happened_at").unwrap_or(0)), format!("{} ({when})", booking_words(&r.string("status"), &name))))
        })
        .collect();
    let bookings: Vec<BookingRow> = found.iter().map(BookingRow::from_row).collect();
    Ok(visible_only(&ctx, db, &place, bookings)
        .await?
        .into_iter()
        .filter_map(|b| {
            let (at, words) = told.remove(&b.id)?;
            Some(TimelineEntry {
                id: format!("booking:{}", b.id),
                type_: "appointment".to_owned(),
                at,
                ref_id: Some(b.id),
                field: None,
                summary: format!("{words}{}", if b.imported { ", imported" } else { "" }),
            })
        })
        .collect())
}
