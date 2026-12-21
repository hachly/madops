// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;

use madops_base::context::{Ctx, kept};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::event_jobs::event_job_input;
use madops_base::record::state::{lock_records, take_records};
use madops_base::record::{db_of, place_of, rows, text};
use madops_base::tool::{Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::availability::occurrences_read;
use crate::booking::{BOOKING_COLUMNS, BookingRow, Versioned, log_booking, remove_reminders};
use crate::defs;
use crate::schemas::id;
use crate::store::{Find, get_object, kinds};
use crate::time::rule_problem;
use crate::tools::bookings::{Entry, RefundDueCause, close_checkout, refund_due, rule_of, series_cut_before, series_cut_rule, update_booking, with_entry};
use crate::tools::common::str_of;
use crate::tools::elsewhere::{recheck_clashes_elsewhere, timed};

const CONTACT: &str = "contact";
const WHY: &str = "Its Contact was erased.";
const CLOSE_FOUND: &str = "payments.checkouts.close-found";

struct Made {
    next: BookingRow,
    whole: bool,
}

fn cancelled_for(row: &BookingRow, now: i64) -> Result<Option<Made>, Error> {
    if row.status == "cancelled" {
        return Ok(None);
    }
    let whole = || {
        let mut next = row.clone();
        next.status = "cancelled".to_owned();
        next.cancelled_at = Some(now);
        next.hold_expires_at = None;
        next.reminders = Value::Array(remove_reminders(&row.reminder_list(), None, WHY));
        Made { next, whole: true }
    };
    if row.status == "held" {
        return Ok(Some(whole()));
    }
    let all = occurrences_read(&row.occurrence_source(), None)?;
    let coming: Vec<_> = all.iter().filter(|o| !o.cancelled && o.start > now).collect();
    if coming.is_empty() {
        return Ok(None);
    }
    if row.recurrence.is_none() || !all.iter().any(|o| !o.cancelled && o.start <= now) {
        return Ok(Some(whole()));
    }
    let rule = &row.recurrence_raw;
    let date_of = |o: &crate::availability::OccurrenceRead| o.original_date.clone().unwrap_or_default();
    let last_begun = all.iter().filter(|o| o.start <= now).fold(String::new(), |last, o| if date_of(o) > last { date_of(o) } else { last });
    let mut later: Vec<String> = coming.iter().map(|o| date_of(o)).filter(|d| *d > last_begun).collect();
    later.sort();
    let mut from = later.into_iter().next();
    if let Some(f) = &from {
        let mut cut = series_cut_rule(rule, f);
        if let Value::Object(map) = &mut cut {
            map.insert("startsAt".into(), json!(str_of(rule, "startsAt").unwrap_or("00:00")));
        }
        if rule_problem(&rule_of(&cut)).is_some() {
            from = None;
        }
    }
    let mut next = row.clone();
    for o in &coming {
        let date = date_of(o);
        if from.as_ref().is_none_or(|f| date < *f) {
            let exceptions = with_entry(&next.exceptions_raw, &date, &Entry { status: Some(None), ..Entry::placed("cancelled") });
            next.set_exceptions(exceptions);
        }
    }
    if let Some(from) = &from {
        next = series_cut_before(&next, rule, from)?;
    }
    let starts: Vec<i64> = coming.iter().map(|o| o.start).collect();
    next.reminders = Value::Array(remove_reminders(&row.reminder_list(), Some(&starts), WHY));
    Ok(Some(Made { next, whole: false }))
}

async fn follow(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = ctx.now();
    let contact_id = if str_of(&input, "recordKind") == Some(CONTACT) { str_of(&input, "recordId").map(str::to_owned) } else { None };
    let Some(contact_id) = contact_id else { return Ok(kept(&ctx, json!({ "contactId": null, "cancelled": 0 }))) };
    let ids: Vec<String> = rows(
        db,
        "SELECT id FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND erased_at IS NOT NULL ORDER BY id",
        &[text(&place.sub_account_id), text(&place.account_id), text(&contact_id)],
    )
    .await?
    .iter()
    .map(|r| r.string("id"))
    .collect();
    if ids.is_empty() {
        return Ok(kept(&ctx, json!({ "contactId": contact_id, "cancelled": 0 })));
    }
    let mut taken = vec![contact_id.clone()];
    taken.extend(ids.iter().cloned());
    take_records(db, &place, &taken, &ids).await?;
    let versions = lock_records(db, &place, &ids).await?;
    let found = rows(
        db,
        &format!("SELECT {BOOKING_COLUMNS} FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) ORDER BY id"),
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
    )
    .await?;
    let mut cancelled = 0;
    let mut unpaid: BTreeSet<String> = BTreeSet::new();
    for row in found.iter().map(BookingRow::from_row) {
        let Some(made) = cancelled_for(&row, now)? else { continue };
        let saved = update_booking(db, &place, &made.next, now).await?;
        let version = versions.get(&row.id).copied().unwrap_or(1);
        log_booking(&ctx, Some(&Versioned { row: row.clone(), version }), &saved)?;
        recheck_clashes_elsewhere(&ctx, db, &place, &timed(&row), now).await?;
        let payment_status = str_of(&row.payment, "status");
        let paid_for = row.payment.get("paid") != Some(&Value::Null)
            && matches!(payment_status, Some("paid") | Some("part-paid"))
            && row.payment.get("paymentIds").and_then(Value::as_array).is_some_and(|ids| !ids.is_empty());
        if made.whole && paid_for {
            let cal = get_object(db, &place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
            refund_due(&ctx, &row, &cal.data, &RefundDueCause::Erased);
        }
        if made.whole && row.status == "held" {
            unpaid.insert(row.visit_id.clone().unwrap_or_else(|| row.id.clone()));
        }
        cancelled += 1;
    }
    for id in &unpaid {
        close_checkout(&ctx, id, CLOSE_FOUND).await?;
    }
    let out = json!({ "contactId": contact_id, "cancelled": cancelled });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

pub fn tools() -> Vec<Tool> {
    vec![Tool {
        input: event_job_input(),
        output: z::object([("contactId", id().nullable()), ("cancelled", z::number().int().nonnegative())]),
        handler: handler(follow),
        ..defs::calendars_bookings_erased_follow()
    }]
}
