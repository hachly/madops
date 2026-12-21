// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::record::hooks::{TimelineEntry, TimelineSubject};
use madops_base::record::{Place, db_of, may_do, rows, text};
use madops_base::tool::RoleAction;

use crate::booking::{BOOKING_COLUMNS, BookingRow, visible_only};
use crate::store::kinds;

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
            "SELECT {}, c.data ->> 'name' AS calendar_name
       FROM bookings b
       LEFT JOIN calendar_objects c ON c.sub_account_id = b.sub_account_id AND c.account_id = b.account_id AND c.kind = $4 AND c.id = b.calendar_id
      WHERE b.sub_account_id = $1 AND b.account_id = $2 AND b.contact_id = $3 AND b.status <> 'held'
        AND NOT EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = b.sub_account_id AND r.account_id = b.account_id AND r.kind = 'booking' AND r.id = b.id AND r.deleted_at IS NOT NULL)
      ORDER BY b.start_at DESC, b.id DESC LIMIT 200",
            columns.join(", ")
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(&subject.record.id), text(kinds::CALENDAR)],
    )
    .await?;
    let names: HashMap<String, String> = found.iter().map(|r| (r.string("id"), r.str("calendar_name").unwrap_or_else(|| "a Calendar".to_owned()))).collect();
    let bookings: Vec<BookingRow> = found.iter().map(BookingRow::from_row).collect();
    Ok(visible_only(&ctx, db, &place, bookings)
        .await?
        .into_iter()
        .map(|b| {
            let name = names.get(&b.id).map_or("a Calendar", String::as_str);
            TimelineEntry {
                id: format!("booking:{}", b.id),
                type_: "appointment".to_owned(),
                at: iso_ms(b.start_at),
                ref_id: Some(b.id.clone()),
                field: None,
                summary: format!("{}{}", booking_words(&b.status, name), if b.imported { ", imported" } else { "" }),
            }
        })
        .collect())
}
