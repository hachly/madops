// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::attention::fix_page;
use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::{iso_ms, stringify};
use madops_base::record::{Place, db_of, json_object, place_of, rows, text};
use madops_base::seams::engine::{EventAt, ScheduledEventInput, cancel_events, due_event, schedule_event, take_due};
use madops_base::tool::{Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::availability::{Busy, BusyRow, SeriesException, SeriesRule, SeriesSource, busy_elsewhere, live, occurrences_of};
use crate::booking::BOOKING_KIND;
use crate::defs;
use crate::schemas::id;
use crate::store::kinds;
use crate::time::{DAY, spoken};
use crate::tools::calendars::CALENDARS;
use crate::tools::common::str_of;
use crate::tools::trash::tell_restored_clashes;

pub const CLASHES_CHECK: &str = "calendars.bookings.clashes.check";

const ATTENTION_KEY: &str = "bookings-clash-elsewhere";
const CLASHES_FOUND: &str = "calendars.bookings.clashes-elsewhere";
const CLASHES_GONE: &str = "calendars.bookings.clashes-elsewhere.cleared";
const RECHECK_DUE: &str = "calendars.bookings.clashes.recheck-due";
const RECHECK_KEY: &str = "calendars.clashes-recheck";
pub const PARKED_UNTIL: i64 = 253_370_764_800_000;
const RECHECK_TOOL: &str = "calendars.bookings.clashes.recheck";

const HORIZON_DAYS: i64 = 366;
const MOST_BOOKINGS: i64 = 2_000;
const MOST_NAMED: usize = 20;

pub struct Timed<'a> {
    pub start_at: i64,
    pub end_at: i64,
    pub user_ids: &'a [String],
    pub recurrence: Option<&'a SeriesRule>,
    pub exceptions: &'a [SeriesException],
}

#[derive(Clone, Debug)]
pub struct Other {
    pub user_ids: Vec<String>,
    pub start: i64,
    pub end: i64,
}

#[derive(Clone, Debug)]
pub struct ClashElsewhere {
    pub booking_id: String,
    pub calendar: String,
    pub time_zone: String,
    pub start: i64,
    pub end: i64,
    pub user_ids: Vec<String>,
    pub others: Vec<Other>,
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256_hex(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

fn overlaps_of(user_ids: &[String], start: i64, end: i64, elsewhere: &[Busy]) -> Vec<Other> {
    let mut held: Vec<(String, Other)> = Vec::new();
    for e in elsewhere {
        if !(e.start < end && start < e.end) {
            continue;
        }
        if !e.user_ids.iter().any(|id| user_ids.contains(id)) {
            continue;
        }
        let key = format!("{}:{}", e.start, e.end);
        let at = match held.iter().position(|(k, _)| *k == key) {
            Some(at) => at,
            None => {
                held.push((key, Other { user_ids: Vec::new(), start: e.start, end: e.end }));
                held.len() - 1
            }
        };
        let had = &mut held[at].1;
        had.user_ids = user_ids.iter().filter(|id| had.user_ids.contains(id) || e.user_ids.contains(id)).cloned().collect();
    }
    let mut out: Vec<Other> = held.into_iter().map(|(_, o)| o).collect();
    out.sort_by(|a, b| a.start.cmp(&b.start).then(a.end.cmp(&b.end)));
    out
}

pub async fn clashes_elsewhere(db: &Db, place: &Place, now: i64) -> Result<Vec<ClashElsewhere>, Error> {
    let until = now + HORIZON_DAYS * DAY;
    let coming = rows(
        db,
        &format!(
            "SELECT id, calendar_id, start_at, end_at, time_zone, user_ids, recurrence, exceptions FROM bookings
      WHERE sub_account_id = $1 AND account_id = $2 AND {} AND cardinality(user_ids) > 0
        AND start_at < $4 AND coalesce(series_end_at, CASE WHEN recurrence IS NULL THEN end_at ELSE 'infinity'::timestamptz END) > $3
      ORDER BY start_at, id LIMIT {MOST_BOOKINGS}",
            live()
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(&iso_ms(now)), text(&iso_ms(until))],
    )
    .await?;
    if coming.is_empty() {
        return Ok(Vec::new());
    }
    let timed: Vec<(BusyRow, String)> = coming.iter().map(|r| (BusyRow::from_row(r), r.string("time_zone"))).collect();
    let mut users: Vec<String> = Vec::new();
    for (b, _) in &timed {
        for u in &b.user_ids {
            if !users.contains(u) {
                users.push(u.clone());
            }
        }
    }
    let elsewhere = busy_elsewhere(db, &users, now, until).await?;
    if elsewhere.is_empty() {
        return Ok(Vec::new());
    }
    let mut found: Vec<(String, ClashElsewhere)> = Vec::new();
    for (b, zone) in &timed {
        for o in occurrences_of(&b.series(), None)? {
            if o.state == "cancelled" || o.end <= now || o.start >= until {
                continue;
            }
            let others = overlaps_of(&b.user_ids, o.start, o.end, &elsewhere);
            if others.is_empty() {
                continue;
            }
            let user_ids = b.user_ids.iter().filter(|id| others.iter().any(|other| other.user_ids.contains(id))).cloned().collect();
            found.push((b.calendar_id.clone(), ClashElsewhere { booking_id: b.id.clone(), calendar: String::new(), time_zone: zone.clone(), start: o.start, end: o.end, user_ids, others }));
            break;
        }
    }
    if found.is_empty() {
        return Ok(Vec::new());
    }
    let mut calendar_ids: Vec<String> = Vec::new();
    for (c, _) in &found {
        if !calendar_ids.contains(c) {
            calendar_ids.push(c.clone());
        }
    }
    let names = rows(
        db,
        "SELECT id, data->>'name' AS name FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND id = ANY ($4::uuid[])",
        &[text(&place.sub_account_id), text(&place.account_id), text(kinds::CALENDAR), Param::array(&calendar_ids)],
    )
    .await?;
    let name_of: HashMap<String, String> = names.iter().map(|c| (c.string("id"), c.str("name").unwrap_or_else(|| "An appointment".into()))).collect();
    let mut out: Vec<ClashElsewhere> = found
        .into_iter()
        .map(|(calendar_id, mut clash)| {
            clash.calendar = name_of.get(&calendar_id).cloned().unwrap_or_else(|| "An appointment".into());
            clash
        })
        .collect();
    out.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.booking_id.cmp(&b.booking_id)));
    Ok(out)
}

fn listed(names: &[String]) -> String {
    if names.len() <= 1 {
        return names.first().cloned().unwrap_or_else(|| "Its User".into());
    }
    format!("{} and {}", names[..names.len() - 1].join(", "), names.last().cloned().unwrap_or_default())
}

fn event(ctx: &Ctx, kind: &str, record: Option<&str>, data: Value) {
    let mut e = BusinessEventInput::new(kind, json_object(&data));
    if let Some(id) = record {
        e.record_kind = Some(BOOKING_KIND.into());
        e.record_id = Some(id.to_owned());
    }
    ctx.activity.event(e);
}

pub async fn tell_clashes_elsewhere(ctx: &Ctx, db: &Db, place: &Place, now: i64, said: Option<&str>, given: Option<&[String]>) -> Result<Vec<String>, Error> {
    let clashes = clashes_elsewhere(db, place, now).await?;
    let told_of: Vec<String> = match given {
        Some(g) => g.to_vec(),
        None => {
            let found = rows(
                db,
                "SELECT ARRAY(SELECT jsonb_array_elements_text(coalesce(s.data->'toldOf', '[]'::jsonb))) AS told
           FROM engine.scheduled_event s WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.key = $3",
                &[text(&place.sub_account_id), text(&place.account_id), text(RECHECK_KEY)],
            )
            .await?;
            found.first().map(|r| crate::tools::bookings::strings_of(Some(&r.value("told")))).unwrap_or_default()
        }
    };
    let marked = |mut data: Map<String, Value>| {
        if !told_of.is_empty() {
            data.insert("toldOf".into(), json!(told_of));
        }
        data
    };
    let Some(first) = clashes.first() else {
        if !told_of.is_empty() {
            let mut data = Map::new();
            data.insert("said".into(), json!(""));
            let input = ScheduledEventInput { data: Some(marked(data)), tool: Some(RECHECK_TOOL.into()), ..ScheduledEventInput::new(RECHECK_KEY, RECHECK_DUE, EventAt::Ms(PARKED_UNTIL)) };
            schedule_event(db, &input).await?;
        } else {
            cancel_events(db, RECHECK_KEY).await?;
        }
        if said != Some("") {
            event(ctx, CLASHES_GONE, None, json!({ "attentionResolved": ATTENTION_KEY }));
        }
        return Ok(Vec::new());
    };
    let mut user_ids: Vec<String> = Vec::new();
    for c in &clashes {
        for u in &c.user_ids {
            if !user_ids.contains(u) {
                user_ids.push(u.clone());
            }
        }
    }
    let users = rows(db, "SELECT id, name FROM users WHERE account_id = $1 AND id = ANY ($2::uuid[])", &[text(&place.account_id), Param::array(&user_ids)]).await?;
    let user_name: HashMap<String, String> = users.iter().map(|u| (u.string("id"), u.string("name"))).collect();
    let lines: Vec<String> = clashes
        .iter()
        .take(MOST_NAMED)
        .map(|c| {
            let held: Vec<String> = c
                .others
                .iter()
                .map(|other| {
                    let who = listed(&other.user_ids.iter().map(|id| user_name.get(id).cloned().unwrap_or_else(|| "a User".into())).collect::<Vec<_>>());
                    let verb = if other.user_ids.len() > 1 { "are also held" } else { "is also held" };
                    format!("{who} {verb} in another Sub-account from {} to {}", spoken(other.start, &c.time_zone, true), spoken(other.end, &c.time_zone, true))
                })
                .collect();
            format!("{} on {}: {}.", c.calendar, spoken(c.start, &c.time_zone, true), held.join("; "))
        })
        .collect();
    let more = clashes.len() - lines.len();
    let one = clashes.len() == 1;
    let mut detail = vec![if one { "Move or cancel it here, or change the other time in its Sub-account." } else { "Move or cancel each here, or change the other time in its Sub-account." }.to_owned()];
    detail.extend(lines);
    if more > 0 {
        detail.push(format!("And {more} more."));
    }
    let data = json!({
        "bookingIds": clashes.iter().map(|c| c.booking_id.clone()).collect::<Vec<_>>(),
        "attention": {
            "key": ATTENTION_KEY,
            "kind": "booking-clash",
            "title": if one { "An appointment clashes with one in another Sub-account".to_owned() } else { format!("{} appointments clash with ones in another Sub-account", clashes.len()) },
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
    let soonest_end = clashes.iter().map(|c| c.end).min().unwrap_or(i64::MAX);
    let mut kept_data = Map::new();
    kept_data.insert("said".into(), json!(says));
    let input = ScheduledEventInput { data: Some(marked(kept_data)), now: Some(now), tool: Some(RECHECK_TOOL.into()), ..ScheduledEventInput::new(RECHECK_KEY, RECHECK_DUE, EventAt::Ms(soonest_end + 1_000)) };
    schedule_event(db, &input).await?;
    if said != Some(says.as_str()) {
        event(ctx, CLASHES_FOUND, Some(&first.booking_id), data);
    }
    Ok(clashes.iter().map(|c| c.booking_id.clone()).collect())
}

pub async fn recheck_elsewhere(db: &Db, user_ids: &[String], from: i64, to: i64, trashing: bool) -> Result<(), Error> {
    if user_ids.is_empty() || from >= to {
        return Ok(());
    }
    let function = if trashing { "calendars_recheck_clashes_trashing" } else { "calendars_recheck_clashes_elsewhere" };
    db.query(&format!("SELECT {function}($1::uuid[], $2::timestamptz, $3::timestamptz)"), &[Param::array(user_ids), text(&iso_ms(from)), text(&iso_ms(to))]).await?;
    Ok(())
}

pub async fn recheck_clashes_elsewhere(ctx: &Ctx, db: &Db, place: &Place, before: &Timed<'_>, now: i64) -> Result<(), Error> {
    tell_restored_clashes(ctx, db, place, now, &[]).await?;
    if before.user_ids.is_empty() {
        return Ok(());
    }
    let until = now + HORIZON_DAYS * DAY;
    let source = SeriesSource { start_at: before.start_at, end_at: before.end_at, recurrence: before.recurrence, exceptions: before.exceptions };
    let was: Vec<_> = occurrences_of(&source, None)?.into_iter().filter(|o| o.state != "cancelled" && o.end > now && o.start < until).collect();
    if was.is_empty() {
        return Ok(());
    }
    let from = was.iter().map(|o| o.start).min().unwrap_or(i64::MAX);
    let to = was.iter().map(|o| o.end).max().unwrap_or(i64::MIN);
    let elsewhere = busy_elsewhere(db, before.user_ids, from, to).await?;
    if !was.iter().any(|o| !overlaps_of(before.user_ids, o.start, o.end, &elsewhere).is_empty()) {
        return Ok(());
    }
    recheck_elsewhere(db, before.user_ids, from, to, false).await?;
    tell_clashes_elsewhere(ctx, db, place, now, None, None).await?;
    Ok(())
}

pub fn timed(row: &crate::booking::BookingRow) -> Timed<'_> {
    Timed { start_at: row.start_at, end_at: row.end_at, user_ids: &row.user_ids, recurrence: row.recurrence.as_ref(), exceptions: &row.exceptions }
}

pub async fn read_elsewhere_after_restore(ctx: &Ctx, db: &Db, place: &Place, now: i64) -> Result<(), Error> {
    let planned = rows(db, "SELECT key FROM engine.scheduled_event WHERE sub_account_id = $1 AND account_id = $2 AND key = $3", &[text(&place.sub_account_id), text(&place.account_id), text(RECHECK_KEY)]).await?;
    if planned.is_empty() && clashes_elsewhere(db, place, now).await?.is_empty() {
        return Ok(());
    }
    tell_clashes_elsewhere(ctx, db, place, now, None, None).await?;
    Ok(())
}

async fn check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let booking_ids = tell_clashes_elsewhere(&ctx, db, &place, ctx.now(), None, None).await?;
    if input.get("restored") == Some(&Value::Bool(true)) {
        db.query("SELECT calendars_retell_clashes_elsewhere()", &[]).await?;
    }
    Ok(json!({ "clashing": booking_ids.len(), "bookingIds": booking_ids }))
}

async fn recheck(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    if !take_due(db, str_of(&input, "eventId").unwrap_or("")).await? {
        return Ok(kept(&ctx, json!({ "clashing": 0 })));
    }
    let alive = rows(db, "SELECT tenancy.sub_account_live($2::uuid, $1::uuid) AS live", &[text(&place.sub_account_id), text(&place.account_id)]).await?;
    if alive.first().and_then(|r| r.bool("live")) != Some(true) {
        return Ok(kept(&ctx, json!({ "clashing": 0 })));
    }
    let data = input.get("data").cloned().unwrap_or(Value::Null);
    let said = data.get("said").and_then(Value::as_str);
    let told_of: Vec<String> = data.get("toldOf").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    let clashing = tell_clashes_elsewhere(&ctx, db, &place, ctx.now(), said, Some(&told_of)).await?.len();
    let out = json!({ "clashing": clashing });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn freed(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = ctx.now();
    let held = rows(
        db,
        &format!(
            "SELECT u AS user_id FROM bookings, unnest(user_ids) AS u
          WHERE sub_account_id = $1 AND account_id = $2 AND {}
            AND coalesce(series_end_at, CASE WHEN recurrence IS NULL THEN end_at ELSE 'infinity'::timestamptz END) > $3
         UNION
         SELECT (data->>'userId')::uuid FROM calendar_objects
          WHERE sub_account_id = $1 AND account_id = $2 AND kind = $4 AND deleted_at IS NULL
            AND data->>'kind' = 'calendar' AND data->>'status' <> 'disconnected' AND jsonb_array_length(coalesce(data->'busy', '[]'::jsonb)) > 0
         UNION
         SELECT (data->>'userId')::uuid FROM calendar_objects
          WHERE sub_account_id = $1 AND account_id = $2 AND kind = $5 AND deleted_at IS NULL
            AND data->>'userId' IS NOT NULL AND (data->>'lastEnd')::timestamptz > $3",
            live()
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(&iso_ms(now)), text(kinds::CONNECTION), text(kinds::BLOCK)],
    )
    .await?;
    let user_ids: Vec<String> = held.iter().map(|h| h.string("user_id")).collect();
    recheck_elsewhere(db, &user_ids, now, now + HORIZON_DAYS * DAY, true).await?;
    Ok(kept(&ctx, json!({})))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            input: z::object([(
                "restored",
                z::boolean()
                    .optional()
                    .describe("Set by a restore: the Sub-account was just brought back from the trash, so each other Sub-account told of a clash with it before it went reads its bookings again and is told again."),
            )]),
            output: z::object([("clashing", z::number().int().nonnegative()), ("bookingIds", z::array(id()))]),
            handler: handler(check),
            ..defs::calendars_bookings_clashes_check()
        },
        Tool { input: due_event(), output: z::object([("clashing", z::number().int().nonnegative())]), handler: handler(recheck), ..defs::calendars_bookings_clashes_recheck() },
        Tool { input: z::object(Vec::<(&str, z::Schema)>::new()), output: z::object(Vec::<(&str, z::Schema)>::new()), handler: handler(freed), ..defs::calendars_bookings_clashes_recheck_elsewhere() },
    ]
}
