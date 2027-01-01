// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::Arc;

use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, Ctx, OutsideAgain, OutsideOptions, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::event_jobs::event_job_input;
use madops_base::json::{iso_ms, stringify};
use madops_base::record::hooks::{Ahead, Paid, TrashFollower, TrashMove, UndoLine};
use madops_base::record::state::{is_state_snapshot, trashed_among};
use madops_base::record::{Place, db_of, json_object, place_of, rows, text};
use madops_base::seams::calendar_providers::{BookedMeeting, OutsideMethod, OutsideProvider};
use madops_base::seams::engine::{EventAt, ScheduledEventInput, cancel_events, schedule_event};
use madops_base::tool::{Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::availability::{FitOptions, NOT_TRASHED, Team, fits, occurrences_read, setting_for};
use crate::booking::{BOOKING_COLUMNS, BOOKING_KIND, BookingRow, booking_saved, booking_withdrawn, calendar_zone, drop_passed, keep_row_events, load_booking, load_bookings, tells_contact};
use crate::defs;
use crate::schemas::id;
use crate::store::{Find, Obj, get_object, kinds, list_objects, same_value};
use crate::sync::{PARKED, providers_of, unpark_when};
use crate::time::{DAY, spoken};
use crate::tools::bookings::{money_if_cancelled, refused, strings_of, visit_calendars, visit_rows};
use crate::tools::calendars::CALENDARS;
use crate::tools::common::str_of;
use crate::tools::confirmations::resume_confirmations;
use crate::tools::elsewhere::{PARKED_UNTIL, read_elsewhere_after_restore, recheck_clashes_elsewhere, sha256_hex, timed};
use crate::tools::waitlist::look_again;

const CONTACT: &str = "contact";
pub const CONTACT_TRASH_MOVED: &str = "calendars.contact.trash-moved";

const RESTORED_KEY: &str = "bookings-clash-restored";
const RESTORED_FOUND: &str = "calendars.bookings.clashes-restored";
const RESTORED_GONE: &str = "calendars.bookings.clashes-restored.cleared";
const RESTORED_STATE_KEY: &str = "calendars.restored-clashes";
const RESTORED_TIMER_KEY: &str = "calendars.restored-clashes-timer";
const RESTORED_RECHECK_DUE: &str = "calendars.bookings.clashes-restored.recheck-due";
const MOST_NAMED: usize = 20;

async fn in_own_place(db: &Db, place: &Place) -> Result<bool, Error> {
    let here = rows(db, "SELECT tenancy.sub_account_id() IS NOT DISTINCT FROM $1::uuid AS here", &[text(&place.sub_account_id)]).await?;
    Ok(here.first().and_then(|r| r.bool("here")) == Some(true))
}

async fn plan_follow(db: &Db, place: &Place, contact_ids: &[String]) -> Result<(), Error> {
    let mut ids: Vec<String> = Vec::new();
    for id in contact_ids {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    if ids.is_empty() || !in_own_place(db, place).await? {
        return Ok(());
    }
    for id in &ids {
        let input = ScheduledEventInput {
            record_kind: Some(CONTACT.into()),
            record_id: Some(id.clone()),
            data: Some(Map::new()),
            now: Some(0),
            ..ScheduledEventInput::new(format!("calendars.contact-trash:{id}"), CONTACT_TRASH_MOVED, EventAt::Ms(0))
        };
        schedule_event(db, &input).await?;
    }
    Ok(())
}

struct Parked<'a> {
    id: &'a str,
    location: &'a Value,
    user_ids: &'a [String],
}

async fn keep_meetings_for_purge(db: &Db, trashed: &[Parked<'_>], back: &[&str]) -> Result<(), Error> {
    for b in trashed {
        let Some(url) = b.location.get("videoUrl").filter(|u| !u.is_null()) else { continue };
        let mut data = Map::new();
        data.insert("url".into(), url.clone());
        data.insert("userId".into(), b.user_ids.first().map_or(Value::Null, |u| json!(u)));
        data.insert("provider".into(), b.location.get("provider").filter(|p| !p.is_null()).cloned().unwrap_or(Value::Null));
        let input = ScheduledEventInput {
            record_kind: Some(BOOKING_KIND.into()),
            record_id: Some(b.id.to_owned()),
            data: Some(data),
            ..ScheduledEventInput::new(format!("calendars.meeting-on-purge:{}", b.id), MEETING_ON_PURGE, EventAt::Ms(PARKED_UNTIL))
        };
        schedule_event(db, &input).await?;
    }
    for b in back {
        cancel_events(db, &format!("calendars.meeting-on-purge:{b}")).await?;
    }
    Ok(())
}

pub const MEETING_ON_PURGE: &str = "calendars.booking.meeting-on-purge";

pub async fn bookings_following_contacts(db: &Db, place: &Place, moved: &[TrashMove]) -> Result<Vec<TrashFollower>, Error> {
    let contacts: Vec<&TrashMove> = moved.iter().filter(|m| m.kind == CONTACT).collect();
    if contacts.is_empty() {
        return Ok(Vec::new());
    }
    let mut out: Vec<TrashFollower> = Vec::new();
    let mut touched: Vec<String> = Vec::new();
    let trashed: Vec<&&TrashMove> = contacts.iter().filter(|m| m.was.is_none() && m.deleted_at.is_some()).collect();
    if !trashed.is_empty() {
        let pairs: Vec<Value> = trashed.iter().map(|m| json!({ "id": m.id, "at": m.deleted_at })).collect();
        let found = rows(
            db,
            "SELECT b.id, b.contact_id, x.at, b.status, b.location, b.user_ids FROM bookings b
         JOIN jsonb_to_recordset($3::jsonb) AS x(id uuid, at text) ON b.contact_id = x.id
         CROSS JOIN LATERAL (SELECT 1 FROM records r WHERE r.sub_account_id = b.sub_account_id AND r.account_id = b.account_id AND r.id = b.id AND r.deleted_at IS NULL OFFSET 0) r
        WHERE b.sub_account_id = $1 AND b.account_id = $2
        ORDER BY b.id",
            &[text(&place.sub_account_id), text(&place.account_id), Param::json(&Value::Array(pairs))],
        )
        .await?;
        for f in &found {
            out.push(TrashFollower { id: f.string("id"), deleted_at: f.str("at") });
            touched.push(f.string("contact_id"));
        }
        if in_own_place(db, place).await? {
            let held: Vec<(String, Value, Vec<String>)> = found
                .iter()
                .filter(|f| f.string("status") != "cancelled")
                .map(|f| (f.string("id"), f.value("location"), crate::tools::bookings::strings_of(Some(&f.value("user_ids")))))
                .collect();
            let parked: Vec<Parked> = held.iter().map(|(id, location, user_ids)| Parked { id, location, user_ids }).collect();
            keep_meetings_for_purge(db, &parked, &[]).await?;
        }
    }
    let back: Vec<&&TrashMove> = contacts.iter().filter(|m| m.was.is_some() && m.deleted_at.is_none()).collect();
    if !back.is_empty() {
        let pairs: Vec<Value> = back.iter().map(|m| json!({ "id": m.id, "was": m.was })).collect();
        let found = rows(
            db,
            "SELECT b.id, b.contact_id FROM bookings b
         JOIN records r ON r.sub_account_id = b.sub_account_id AND r.account_id = b.account_id AND r.id = b.id
         JOIN jsonb_to_recordset($3::jsonb) AS x(id uuid, was timestamptz) ON b.contact_id = x.id
        WHERE b.sub_account_id = $1 AND b.account_id = $2 AND r.deleted_at = x.was
        ORDER BY b.id",
            &[text(&place.sub_account_id), text(&place.account_id), Param::json(&Value::Array(pairs))],
        )
        .await?;
        for f in &found {
            out.push(TrashFollower { id: f.string("id"), deleted_at: None });
            touched.push(f.string("contact_id"));
        }
    }
    plan_follow(db, place, &touched).await?;
    Ok(out)
}

fn trash_time_of(snapshot: &Value) -> Option<Option<String>> {
    if !is_state_snapshot(snapshot) {
        return None;
    }
    Some(snapshot.get("deletedAt").and_then(Value::as_str).map(str::to_owned))
}

pub async fn plan_follow_for_undo(db: &Db, place: &Place, lines: &[UndoLine]) -> Result<(), Error> {
    let moving: Vec<&UndoLine> = lines
        .iter()
        .filter(|l| {
            let (before, after) = (trash_time_of(&l.before), trash_time_of(&l.after));
            (l.record_kind == CONTACT || l.record_kind == BOOKING_KIND) && before.is_some() && after.is_some() && before != after
        })
        .collect();
    if moving.is_empty() {
        return Ok(());
    }
    let mut contact_ids: Vec<String> = moving.iter().filter(|l| l.record_kind == CONTACT).map(|l| l.record_id.clone()).collect();
    let booking_ids: Vec<String> = moving.iter().filter(|l| l.record_kind == BOOKING_KIND).map(|l| l.record_id.clone()).collect();
    if !booking_ids.is_empty() {
        let found = rows(db, "SELECT DISTINCT contact_id FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[])", &[text(&place.sub_account_id), text(&place.account_id), Param::array(&booking_ids)]).await?;
        contact_ids.extend(found.iter().map(|f| f.string("contact_id")));
    }
    plan_follow(db, place, &contact_ids).await
}

struct RestoredClash {
    booking_id: String,
    calendar: String,
    time_zone: String,
    start: i64,
    end: i64,
    why: String,
}

fn holds(b: &BookingRow, now: i64) -> bool {
    b.status != "cancelled" && !(b.status == "held" && b.hold_expires_at.unwrap_or(0) <= now)
}

async fn restored_clashes(ctx: &Ctx, db: &Db, place: &Place, ids: &[String], now: i64) -> Result<Vec<RestoredClash>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let trashed = trashed_among(db, place, ids).await?;
    let found: Vec<BookingRow> = load_bookings(db, place, ids).await?.into_iter().filter(|b| !trashed.contains(&b.id) && holds(b, now)).collect();
    let mut out: Vec<RestoredClash> = Vec::new();
    for row in &found {
        let coming: Vec<_> = occurrences_read(&row.occurrence_source(), None)?.into_iter().filter(|o| !o.cancelled && o.end > now).collect();
        if coming.is_empty() {
            continue;
        }
        let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
        let from = coming.iter().map(|o| o.start).min().unwrap_or(i64::MAX);
        let to = coming.iter().map(|o| o.end).max().unwrap_or(i64::MIN);
        let mut setting = setting_for(ctx, db, place, &cal.id, &cal.data, from, to, now, ids).await?;
        setting.window = false;
        setting.by_hand = true;
        setting.busy.retain(|b| b.booking_id.is_some() || b.block_id.is_some());
        let team = Team { user_ids: row.user_ids.clone(), resource_ids: row.resource_ids.clone() };
        for o in &coming {
            let fit = fits(&setting, &team, o.start, o.end, row.seats, FitOptions::default());
            if fit.ok {
                continue;
            }
            out.push(RestoredClash {
                booking_id: row.id.clone(),
                calendar: cal.str("name").unwrap_or("").to_owned(),
                time_zone: row.time_zone.clone(),
                start: o.start,
                end: o.end,
                why: refused(&setting, &fit, o.start, o.end, "id", "").message,
            });
            break;
        }
    }
    out.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.booking_id.cmp(&b.booking_id)));
    Ok(out)
}

fn event(ctx: &Ctx, kind: &str, record: Option<&str>, data: Value) {
    let mut e = BusinessEventInput::new(kind, json_object(&data));
    if let Some(id) = record {
        e.record_kind = Some(BOOKING_KIND.into());
        e.record_id = Some(id.to_owned());
    }
    ctx.activity.event(e);
}

pub async fn appointments_ahead(db: &Db, place: &Place, contact_ids: &[String], now: i64) -> Result<Vec<Ahead>, Error> {
    let found = rows(
        db,
        &format!(
            "SELECT {BOOKING_COLUMNS} FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = ANY ($3::uuid[]) AND status NOT IN ('cancelled', 'showed', 'no-show')
             AND (recurrence IS NOT NULL OR start_at > $4::timestamptz) AND (series_end_at IS NULL OR series_end_at > $4::timestamptz) AND {NOT_TRASHED}"
        ),
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(contact_ids), text(&iso_ms(now))],
    )
    .await?;
    let mut out: Vec<(i64, Ahead)> = Vec::new();
    let mut visits: HashSet<String> = HashSet::new();
    for row in found.iter().map(BookingRow::from_row).filter(|b| holds(b, now)) {
        let left: Vec<i64> = occurrences_read(&row.occurrence_source(), None)?.into_iter().filter(|o| !o.cancelled && o.end > now).map(|o| o.start).collect();
        let Some(start) = left.iter().copied().filter(|start| *start > now).min() else { continue };
        let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
        let name = cal.str("name").unwrap_or("");
        let visit = visit_rows(db, place, &row).await?;
        let told = match &visit {
            Some(visit) => visit_calendars(db, place, visit).await?.values().any(|cal| tells_contact(&cal.data, "cancelled")),
            None => tells_contact(&cal.data, "cancelled"),
        };
        let untold = if told && row.status != "held" { "" } else { ", which sends them no message when it is cancelled" };
        let series = if row.recurrence.is_some() { format!(", the whole series ({} left), next", left.len()) } else { String::new() };
        let mut words = format!("{name}{series} on {}{untold}", spoken(start, &calendar_zone(&cal.data, &row.time_zone), true));
        if visit.iter().flatten().any(|part| part.start_at <= now) {
            words += ", with the part of its visit that has begun";
        }
        let first = row.visit_id.as_ref().is_none_or(|visit| visits.insert(visit.clone()));
        let money = if first { money_if_cancelled(db, place, &row, visit.as_deref(), now).await? } else { None };
        let paid = match money {
            Some(money) => {
                let payer = match row.visit_id.as_ref().filter(|visit| **visit != row.id) {
                    Some(visit) => load_booking(db, place, visit).await?,
                    None => None,
                };
                let payment = &payer.as_ref().unwrap_or(&row).payment;
                Some(Paid {
                    payment_ids: strings_of(payment.get("paymentIds")),
                    stay_ids: money.stays,
                    micros: payment["paid"]["amountMicros"].as_f64().unwrap_or(0.0) as i64,
                    kept_micros: money.kept as i64,
                    back_micros: money.back as i64,
                    whole: money.whole,
                    promised: !money.whole && money.promised > 0.0,
                    currency: money.currency,
                })
            }
            None => None,
        };
        out.push((start, Ahead { record_id: row.contact_id, id: row.id, words, paid, at: now }));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.id.cmp(&b.1.id)));
    Ok(out.into_iter().map(|(_, a)| a).collect())
}

pub async fn tell_restored_clashes(ctx: &Ctx, db: &Db, place: &Place, now: i64, add: &[String]) -> Result<(), Error> {
    let state = rows(
        db,
        "SELECT ARRAY(SELECT jsonb_array_elements_text(coalesce(s.data->'bookingIds', '[]'::jsonb))) AS ids, s.data->>'said' AS said
       FROM engine.scheduled_event s WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.key = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(RESTORED_STATE_KEY)],
    )
    .await?;
    let state = state.first();
    if state.is_none() && add.is_empty() {
        return Ok(());
    }
    let mut ids: Vec<String> = Vec::new();
    for id in state.map(|s| crate::tools::bookings::strings_of(Some(&s.value("ids")))).unwrap_or_default().iter().chain(add.iter()) {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    let clashes = restored_clashes(ctx, db, place, &ids, now).await?;
    let Some(first) = clashes.first() else {
        cancel_events(db, RESTORED_STATE_KEY).await?;
        cancel_events(db, RESTORED_TIMER_KEY).await?;
        if state.is_some() {
            event(ctx, RESTORED_GONE, None, json!({ "attentionResolved": RESTORED_KEY }));
        }
        return Ok(());
    };
    let lines: Vec<String> = clashes.iter().take(MOST_NAMED).map(|c| format!("{} on {}: {}", c.calendar, spoken(c.start, &c.time_zone, true), c.why)).collect();
    let more = clashes.len() - lines.len();
    let one = clashes.len() == 1;
    let mut detail = vec![if one { "Move or cancel it, or the other one." } else { "Move or cancel each, or the other one." }.to_owned()];
    detail.extend(lines);
    if more > 0 {
        detail.push(format!("And {more} more."));
    }
    let booking_ids: Vec<String> = clashes.iter().map(|c| c.booking_id.clone()).collect();
    let data = json!({
        "bookingIds": booking_ids,
        "attention": {
            "key": RESTORED_KEY,
            "kind": "booking-clash",
            "title": if one { "An appointment brought back from the trash clashes with one booked since".to_owned() } else { format!("{} appointments brought back from the trash clash with ones booked since", clashes.len()) },
            "detail": detail.join("\n"),
            "about": { "kind": BOOKING_KIND, "id": first.booking_id },
            "fix": {
                "label": "Open Calendars",
                "tool": null,
                "input": null,
                "url": fix_page(ctx.tenant.sub_account_id.as_deref(), "calendars"),
            },
            "deadline": null,
            "right": { "module": CALENDARS, "action": "edit" },
        },
    });
    let says = sha256_hex(&stringify(&data));
    let mut kept_data = Map::new();
    kept_data.insert("bookingIds".into(), json!(booking_ids));
    kept_data.insert("said".into(), json!(says));
    schedule_event(db, &ScheduledEventInput { data: Some(kept_data), ..ScheduledEventInput::new(RESTORED_STATE_KEY, RESTORED_RECHECK_DUE, EventAt::Ms(PARKED_UNTIL)) }).await?;
    let soonest_end = clashes.iter().map(|c| c.end).min().unwrap_or(i64::MAX);
    schedule_event(db, &ScheduledEventInput { data: Some(Map::new()), now: Some(now), ..ScheduledEventInput::new(RESTORED_TIMER_KEY, RESTORED_RECHECK_DUE, EventAt::Ms(soonest_end + 1_000)) }).await?;
    if state.and_then(|s| s.str("said")).as_deref() != Some(says.as_str()) {
        event(ctx, RESTORED_FOUND, Some(&first.booking_id), data);
    }
    Ok(())
}

async fn follow(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = ctx.now();
    if str_of(&input, "type") == Some(RESTORED_RECHECK_DUE) {
        tell_restored_clashes(&ctx, db, &place, now, &[]).await?;
        let out = json!({ "contactId": null, "trashed": 0, "back": 0 });
        return Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) });
    }
    let contact_id = if str_of(&input, "recordKind") == Some(CONTACT) { str_of(&input, "recordId").map(str::to_owned) } else { None };
    let Some(contact_id) = contact_id else { return Ok(kept(&ctx, json!({ "contactId": null, "trashed": 0, "back": 0 }))) };
    let found_rows = rows(
        db,
        &format!("SELECT {BOOKING_COLUMNS}, NOT {NOT_TRASHED} AS trashed FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 ORDER BY id"),
        &[text(&place.sub_account_id), text(&place.account_id), text(&contact_id)],
    )
    .await?;
    let found: Vec<(BookingRow, bool)> = found_rows.iter().map(|r| (BookingRow::from_row(r), r.bool("trashed") == Some(true))).collect();
    let coming: Vec<&(BookingRow, bool)> = found
        .iter()
        .filter(|(b, _)| {
            holds(b, now)
                && match b.series_end_at {
                    None => b.recurrence.is_some() || b.end_at > now - DAY,
                    Some(end) => end > now - DAY,
                }
        })
        .collect();
    if !coming.is_empty() {
        let ids: Vec<String> = coming.iter().map(|(b, _)| b.id.clone()).collect();
        db.execute(
            &format!(
                "UPDATE bookings SET synced_at = NULL, sync_attempts = 0, {} WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND (synced_at IS NOT NULL OR sync_claimed_until = '{PARKED}'::timestamptz)",
                unpark_when("true")
            ),
            &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
        )
        .await?;
    }
    let back: Vec<&BookingRow> = coming.iter().filter(|(_, t)| !t).map(|(b, _)| b).collect();
    let trashed: Vec<&BookingRow> = coming.iter().filter(|(_, t)| *t).map(|(b, _)| b).collect();
    for (b, in_trash) in &found {
        if *in_trash {
            booking_withdrawn(&ctx, b)?;
        } else {
            booking_saved(&ctx, None, b)?;
        }
    }
    let parked: Vec<Parked> = found.iter().filter(|(b, t)| *t && b.status != "cancelled").map(|(b, _)| Parked { id: &b.id, location: &b.location, user_ids: &b.user_ids }).collect();
    let returned: Vec<&str> = found.iter().filter(|(_, t)| !t).map(|(b, _)| b.id.as_str()).collect();
    keep_meetings_for_purge(db, &parked, &returned).await?;
    for (b, _) in found.iter().filter(|(_, t)| !t) {
        let reminders = drop_passed(&b.reminder_list(), now, "Dropped: its time had passed when the appointment came back from the trash.");
        let next = Value::Array(reminders);
        if !same_value(&next, &b.reminders) {
            db.execute("UPDATE bookings SET reminders = $4::jsonb WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(&b.id), Param::json(&next)]).await?;
        }
        let mut row = b.clone();
        row.reminders = next;
        keep_row_events(db, &row, now).await?;
    }
    for b in &trashed {
        recheck_clashes_elsewhere(&ctx, db, &place, &timed(b), now).await?;
        look_again(db, &b.calendar_id, now).await?;
    }
    if !back.is_empty() {
        let ids: Vec<String> = back.iter().map(|b| b.id.clone()).collect();
        resume_confirmations(db, &place, &ids).await?;
        read_elsewhere_after_restore(&ctx, db, &place, now).await?;
        tell_restored_clashes(&ctx, db, &place, now, &ids).await?;
    }
    let out = json!({ "contactId": contact_id, "trashed": trashed.len(), "back": back.len() });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

const MEETINGS_ENDED: &str = "calendars.bookings.purge.meetings-ended";

struct EndAsk {
    key: String,
    booking_id: String,
    on: Vec<(Option<Arc<dyn OutsideProvider>>, String, BookedMeeting)>,
}

async fn purged(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let gone = rows(
        db,
        "SELECT s.key, s.record_id, s.data FROM engine.scheduled_event s
          WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.key LIKE 'calendars.meeting-on-purge:%' AND s.type = $3
            AND NOT EXISTS (SELECT 1 FROM records r WHERE r.sub_account_id = s.sub_account_id AND r.account_id = s.account_id AND r.id = s.record_id)
          ORDER BY s.key",
        &[text(&place.sub_account_id), text(&place.account_id), text(MEETING_ON_PURGE)],
    )
    .await?;
    if gone.is_empty() {
        return Ok(kept(&ctx, json!({ "ended": 0, "waiting": 0 })));
    }
    let connections: Vec<Obj> = list_objects(db, &place, kinds::CONNECTION, Some(false), None)
        .await?
        .into_iter()
        .filter(|c| str_of(&c.data, "kind") == Some("video") && str_of(&c.data, "status") != Some("disconnected"))
        .collect();
    let providers = providers_of(&ctx.services.seams());
    let asks: Vec<EndAsk> = gone
        .iter()
        .map(|m| {
            let data = m.value("data");
            let booking_id = m.string("record_id");
            let user = data.get("userId").and_then(Value::as_str);
            let provider = data.get("provider").and_then(Value::as_str);
            let url = data.get("url").and_then(Value::as_str).unwrap_or("").to_owned();
            let on = connections
                .iter()
                .filter(|c| user.is_some() && str_of(&c.data, "userId") == user && (provider.is_none() || str_of(&c.data, "provider") == provider))
                .map(|c| {
                    let known = providers.get(str_of(&c.data, "provider").unwrap_or(""));
                    let asked = known.map(|k| k.for_sub_account(&place.sub_account_id).unwrap_or_else(|| k.clone()));
                    (asked, str_of(&c.data, "account").unwrap_or("").to_owned(), BookedMeeting { booking_id: booking_id.clone(), url: url.clone() })
                })
                .collect();
            EndAsk { key: m.string("key"), booking_id, on }
        })
        .collect();
    let total = asks.len();
    let done = ctx
        .services
        .outside(
            Box::new(move |_caller| {
                Box::pin(async move {
                    let mut out = Vec::new();
                    for ask in &asks {
                        let mut ok = true;
                        let mut asked = false;
                        for (provider, account, meeting) in &ask.on {
                            let Some(provider) = provider.as_ref().filter(|p| p.offers(OutsideMethod::EndMeeting)) else { continue };
                            match provider.end_meeting(account, meeting).await {
                                Some(Err(_)) => ok = false,
                                _ => asked = true,
                            }
                        }
                        if ok {
                            out.push(json!({ "key": ask.key, "bookingId": ask.booking_id, "asked": asked }));
                        }
                    }
                    Ok(Value::Array(out))
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::ChecksFirst) }),
        )
        .await?;
    let done: Vec<Value> = done.as_array().cloned().unwrap_or_default();
    let after = db_of(&ctx)?;
    for d in &done {
        cancel_events(after, str_of(d, "key").unwrap_or("")).await?;
    }
    let out = json!({ "ended": done.len(), "waiting": total - done.len() });
    if done.is_empty() {
        return Ok(kept(&ctx, out));
    }
    let ids = |asked: bool| -> Vec<Value> { done.iter().filter(|d| d.get("asked").and_then(Value::as_bool) == Some(asked)).filter_map(|d| d.get("bookingId").cloned()).collect() };
    ctx.activity.event(BusinessEventInput::new(MEETINGS_ENDED, json_object(&json!({ "bookingIds": ids(true), "noConnection": ids(false) }))));
    Ok(out)
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            input: event_job_input(),
            output: z::object([("contactId", id().nullable()), ("trashed", z::number().int().nonnegative()), ("back", z::number().int().nonnegative())]),
            handler: handler(follow),
            ..defs::calendars_bookings_trash_follow()
        },
        Tool {
            input: event_job_input(),
            output: z::object([("ended", z::number().int().nonnegative()), ("waiting", z::number().int().nonnegative())]),
            handler: handler(purged),
            ..defs::calendars_bookings_purge_meetings()
        },
    ]
}
