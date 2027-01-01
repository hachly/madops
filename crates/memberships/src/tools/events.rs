// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{ChangeLine, Ctx, NestedCallOptions, OutsideAgain, OutsideOptions, kept};
use madops_base::db::{Db, Param, database_now};
use madops_base::error::Error;
use madops_base::ids::is_uuid;
use madops_base::js::date_parse;
use madops_base::json::num;
use madops_base::kit::uuidv7;
use madops_base::record::access::{require_staff, user_in_sub_account};
use madops_base::record::country::{place_country, place_language};
use madops_base::record::kinds::standard_values;
use madops_base::record::state::Restored;
use madops_base::record::util::acting_user;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, RecordUndoTarget, db_of, forbidden, hold_records, invalid, json_object, not_found, one, place_of, record_tool, rows, text};
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, due_event, schedule_event, take_due};
use madops_base::seams::rooms::{LiveRooms, RoomAccess};
use madops_base::shared::js::parts;
use madops_base::shared::words;
use madops_base::shared::wall_clock::{add_days, add_months, date_of, instant_at, is_time_zone, offset_at, time_zone};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, UndoRule, handler};
use madops_base::visibility::RecordVisibility;
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Map, Value, json};

use super::common::{ID, MEMBER, actor, instant, instant_of, name_of};
use super::portal::{business_name, member_part};
use crate::access::{Opened, member_here, opened_for, opens};
use crate::community::{group_member, in_group};
use crate::deps::{Deps, deps};
use crate::members::{Shown, is_member, member_row, shown_key, shown_names};
use crate::portal::{PORTAL_URL_CALLS, portal_action, portal_url};
use crate::store::{Find, MEMBERSHIPS, NewObject, ObjectPatch, ObjectRow, ObjectUndo, config_copy, find_object, get_object, insert_object, list_objects, log_object, member_data, patch_holds, update_object};
use crate::util::{at, big, iso, ms_of};
use crate::video::storage::source_key;
use crate::video::videos::{NewVideo, VIDEO_LINE, VideoRow, insert_video};
use madops_base::json::str_of;
use madops_base::json::strings;

pub const JOIN_EARLY_MS: i64 = 10 * 60_000;

const KEEP_DUE: &str = "memberships.live.recording";
const KEEP_TOOL: &str = "memberships.live.recordings.keep";
const KEEP_EVERY_MS: i64 = 5 * 60_000;
const KEEP_TRIES: f64 = 12.0;

const REMIND_DUE: &str = "memberships.event.reminder";
const REMIND_TOOL: &str = "memberships.events.remind";
const TELL_DUE: &str = "memberships.event.change";
const TELL_TOOL: &str = "memberships.events.tell";
const EVENTS_PURPOSE: &str = "informational:portal-events";

const EVENT_LINE: &str = "membership-event";
const SESSION_LINE: &str = "membership-live-session";
const NOT_ADMITTED: &str = "This room admits only the people its session allows.";

fn repeat() -> Schema {
    z::object([("every", z::enumeration(&["day", "week", "month"])), ("until", instant().nullable().default(Value::Null))])
}

fn location() -> Schema {
    z::discriminated_union("kind", vec![z::object([("kind", z::literal("live"))]), z::object([("kind", z::literal("venue")), ("venue", z::string().min(1).max(500))])])
}

fn event_out_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("description", z::string()),
        ("status", z::enumeration(&["scheduled", "cancelled"])),
        ("communityId", ID.clone().nullable()),
        ("offerId", ID.clone().nullable()),
        ("startsAt", instant()),
        ("endsAt", instant()),
        ("timeZone", z::string()),
        ("repeat", repeat().nullable()),
        ("location", location()),
        ("recordingVideoIds", z::array(ID.clone())),
    ])
}

fn present(d: &Value, key: &str) -> Option<Value> {
    d.get(key).filter(|v| !v.is_null()).cloned()
}

fn event_out(e: &ObjectRow) -> Value {
    let d = &e.data;
    json!({
        "id": e.id,
        "name": e.name,
        "description": present(d, "description").unwrap_or(json!("")),
        "status": if e.status == "cancelled" { "cancelled" } else { "scheduled" },
        "communityId": present(d, "communityId").unwrap_or(Value::Null),
        "offerId": present(d, "offerId").unwrap_or(Value::Null),
        "startsAt": d.get("startsAt").cloned().unwrap_or(Value::Null),
        "endsAt": d.get("endsAt").cloned().unwrap_or(Value::Null),
        "timeZone": d.get("timeZone").cloned().unwrap_or(Value::Null),
        "repeat": present(d, "repeat").unwrap_or(Value::Null),
        "location": present(d, "location").unwrap_or(json!({ "kind": "live" })),
        "recordingVideoIds": present(d, "recordingVideoIds").unwrap_or(json!([])),
    })
}

fn iso_of(text: &str) -> String {
    date_parse(text).map(iso).unwrap_or_default()
}

fn zone_of(d: &Value) -> &str {
    d.get("timeZone").and_then(Value::as_str).filter(|zone| is_time_zone(zone)).unwrap_or("UTC")
}

fn cancelled_on(d: &Value, at: i64) -> bool {
    let day = date_of(at, zone_of(d));
    strings(d.get("cancelledOccurrences")).iter().filter_map(|c| date_parse(c)).any(|c| date_of(c, zone_of(d)) == day)
}

pub fn next_occurrence(d: &Value, at: i64) -> Option<(i64, i64)> {
    let start = date_parse(d.get("startsAt").and_then(Value::as_str)?)?;
    let length = date_parse(d.get("endsAt").and_then(Value::as_str)?)? - start;
    let repeat = d.get("repeat").filter(|r| r.is_object());
    let until = repeat.and_then(|r| r.get("until")).and_then(Value::as_str).filter(|u| !u.is_empty()).and_then(date_parse);
    let every = repeat.and_then(|r| r.get("every")).and_then(Value::as_str);
    let zone = zone_of(d);
    let wall = iso(start + offset_at(start, zone));
    let (day, time) = (&wall[..10], &wall[11..19]);
    for i in 0..2000_i64 {
        let s = match every {
            _ if i == 0 => start,
            Some("day") => instant_at(&add_days(day, i), time, zone),
            Some("week") => instant_at(&add_days(day, i * 7), time, zone),
            _ => instant_at(&add_months(day, i), time, zone),
        };
        if until.is_some_and(|u| s > u) {
            return None;
        }
        if s + length > at && !cancelled_on(d, s) {
            return Some((s, s + length));
        }
        if repeat.is_none() {
            return None;
        }
    }
    None
}

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sept", "Oct", "Nov", "Dec"];

fn local_time(at: i64, zone: &str) -> Result<String, Error> {
    if !is_time_zone(zone) {
        return Err(Error::other(format!("Invalid time zone specified: {zone}")));
    }
    let p = parts(at + offset_at(at, zone));
    Ok(format!("{}, {} {} {}, {:02}:{:02} ({zone})", WEEKDAYS[p.weekday as usize], p.day, MONTHS[(p.month - 1) as usize], p.year, p.hour, p.minute))
}

async fn member_reaches(db: &Db, place: &Place, contact_id: &str, event: &ObjectRow, at_ms: i64) -> Result<bool, Error> {
    let opened = opened_for(db, place, contact_id, at_ms).await?;
    if opens(&opened, "event", &event.id) {
        return Ok(true);
    }
    let d = &event.data;
    if let Some(offer) = d.get("offerId").and_then(Value::as_str).filter(|o| !o.is_empty()) {
        if opened.offers.contains(offer) {
            return Ok(true);
        }
    }
    if let Some(community) = d.get("communityId").and_then(Value::as_str).filter(|c| !c.is_empty()) {
        return in_group_of(db, place, community, contact_id, &opened).await;
    }
    Ok(false)
}

async fn in_group_of(db: &Db, place: &Place, community_id: &str, contact_id: &str, opened: &Opened) -> Result<bool, Error> {
    let row = group_member(db, place, community_id, contact_id, false).await?;
    Ok(in_group(row.as_ref().map(|r| r.status.as_str()), opened, community_id))
}

fn day_before(starts: i64, zone: &str) -> i64 {
    let wall = iso(starts + offset_at(starts, zone));
    instant_at(&add_days(&wall[..10], -1), &wall[11..19], zone)
}

async fn plan_reminder(db: &Db, event: &ObjectRow, after: Option<i64>, now: i64) -> Result<(), Error> {
    let zone = zone_of(&event.data);
    let key = format!("{REMIND_DUE}:{}", event.id);
    let mut next = if event.status == "scheduled" && event.deleted_at.is_none() { next_occurrence(&event.data, after.unwrap_or(now)) } else { None };
    while let Some((starts, ends)) = next {
        if after.is_none_or(|after| starts > after) && day_before(starts, zone) > now {
            break;
        }
        next = next_occurrence(&event.data, ends);
    }
    let Some((starts, _)) = next else {
        cancel_events(db, &key).await?;
        return Ok(());
    };
    let mut due = ScheduledEventInput::new(key, REMIND_DUE, day_before(starts, zone));
    due.record_kind = Some(EVENT_LINE.to_owned());
    due.record_id = Some(event.id.clone());
    due.data = Some(json_object(&json!({ "occurrence": iso(starts) })));
    due.now = Some(now);
    due.tool = Some(REMIND_TOOL.to_owned());
    schedule_event(db, &due).await?;
    Ok(())
}

async fn plan_tell(db: &Db, event_id: &str, change: &str, occurrence: Option<String>, now: i64) -> Result<(), Error> {
    let mut due = ScheduledEventInput::new(format!("{TELL_DUE}:{event_id}:{}", uuidv7()), TELL_DUE, now);
    due.record_kind = Some(EVENT_LINE.to_owned());
    due.record_id = Some(event_id.to_owned());
    due.data = Some(json_object(&json!({ "change": change, "occurrence": occurrence })));
    due.now = Some(now);
    due.tool = Some(TELL_TOOL.to_owned());
    schedule_event(db, &due).await?;
    Ok(())
}

pub struct EventUndo;

const EVENT_OBJECTS: ObjectUndo = ObjectUndo { kind: "event" };

#[async_trait]
impl RecordUndoTarget for EventUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        EVENT_OBJECTS.lock_version(db, place, id).await
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, state: &Value, was: Option<&Value>, ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let trash = Find { trash: true, ..Find::default() };
        let before = find_object(db, place, "event", id, trash).await?;
        let done = EVENT_OBJECTS.restore(db, place, id, state, was, ctx).await?;
        let after = find_object(db, place, "event", id, trash).await?;
        if let (Some(before), Some(after)) = (before, after) {
            let now = database_now(db).await?;
            let live = after.status == "scheduled" && after.deleted_at.is_none();
            if live && before.status == "cancelled" {
                plan_tell(db, id, "back-on", None, now).await?;
            } else if live {
                let still: BTreeSet<String> = strings(after.data.get("cancelledOccurrences")).into_iter().collect();
                for at in strings(before.data.get("cancelledOccurrences")) {
                    if !still.contains(&at) {
                        plan_tell(db, id, "back-on", Some(at), now).await?;
                    }
                }
            }
            plan_reminder(db, &after, None, now).await?;
        }
        Ok(done)
    }

    async fn describe(&self, db: &Db, place: &Place, id: &str, visibility: &RecordVisibility) -> Result<Option<String>, Error> {
        EVENT_OBJECTS.describe(db, place, id, visibility).await
    }
}

async fn attending(db: &Db, place: &Place, event_id: &str, reminders_only: bool) -> Result<Vec<String>, Error> {
    let answers = rows(
        db,
        "SELECT contact_id FROM membership_rsvps\n      WHERE sub_account_id = $1 AND account_id = $2 AND event_id = $3 AND answer IN ('going', 'maybe')\n        AND (NOT $4::boolean OR (answer = 'going' AND reminders))\n      ORDER BY contact_id",
        &[text(&place.sub_account_id), text(&place.account_id), text(event_id), Param::from(reminders_only)],
    )
    .await?;
    Ok(answers.iter().map(|row| row.string("contact_id")).collect())
}

async fn hold_attendees(db: &Db, place: &Place, event_id: Option<&str>, reminders_only: bool) -> Result<BTreeSet<String>, Error> {
    let ids = match event_id {
        None => Vec::new(),
        Some(id) => attending(db, place, id, reminders_only).await?,
    };
    hold_records(db, place, &ids).await?;
    Ok(ids.into_iter().collect())
}

async fn going_to(db: &Db, place: &Place, event: &ObjectRow, at_ms: i64, reminders_only: bool, held: &BTreeSet<String>) -> Result<Vec<String>, Error> {
    if held.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for id in attending(db, place, &event.id, reminders_only).await? {
        if !held.contains(&id) || !is_member(member_row(db, place, &id, false).await?.as_ref()) {
            continue;
        }
        if member_reaches(db, place, &id, event, at_ms).await? {
            out.push(id);
        }
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
async fn email_members(ctx: &Ctx, db: &Db, place: &Place, event: &ObjectRow, contact_ids: &[String], key: &str, say: impl Fn(&str, &str) -> (String, String), starts_at: Option<i64>) -> Result<i64, Error> {
    let Some(portal) = member_part(db, place, "events").await.ok() else { return Ok(0) };
    if contact_ids.is_empty() {
        return Ok(0);
    }
    let language = place_language(db, place).await?;
    let country = place_country(db, place).await?;
    let business = business_name(ctx, &portal).await?;
    let url = portal_url(ctx, &portal).await?.unwrap_or_default();
    let base = url.strip_suffix('/').unwrap_or(&url).to_owned();
    let emails = standard_values(db, place, "contact", contact_ids, &["email".to_owned()], false).await?;
    let mut sent = 0;
    for contact_id in contact_ids {
        let email = emails.get(contact_id).and_then(|e| e.get("email")).and_then(Value::as_str).unwrap_or("");
        if email.is_empty() {
            continue;
        }
        let profile_zone = member_row(db, place, contact_id, false).await?.and_then(|m| m.profile.get("timeZone").and_then(Value::as_str).map(str::to_owned));
        let zone = profile_zone.unwrap_or_else(|| event.data.get("timeZone").and_then(Value::as_str).unwrap_or("").to_owned());
        let Some(starts_at) = starts_at else { return Err(Error::other("Invalid time value")) };
        if !is_time_zone(&zone) {
            return Err(Error::other(format!("Invalid time zone specified: {zone}")));
        }
        let when = words::moment_said(language, starts_at, &zone, country.as_deref());
        let (subject, lead) = say(language, &when);
        let about = words::words(language, "server.portal.eventAbout", &[("event", &event.name), ("when", &when), ("business", &business)]);
        let open = words::labelled(language, &words::words(language, "server.portal.openAction", &[]), &base);
        let body = format!("{lead}\n\n{about}\n\n{open}");
        let out = ctx
            .tools()
            .call_with(
                "conversations.send",
                json!({ "contactId": contact_id, "channel": "email", "subject": subject, "body": body, "purpose": EVENTS_PURPOSE, "system": portal_action(language, &base, "server.portal.openAction") }),
                NestedCallOptions { key: Some(format!("{key}-{contact_id}")), ..NestedCallOptions::default() },
            )
            .await?;
        if out.into_result().is_ok() {
            sent += 1;
        }
    }
    Ok(sent)
}

fn check_times(starts_at: Option<&str>, ends_at: Option<&str>) -> Result<(), Error> {
    let s = instant_of(starts_at, "startsAt")?;
    let e = instant_of(ends_at, "endsAt")?;
    if let (Some(s), Some(e)) = (s, e) {
        if e <= s {
            return Err(invalid("endsAt", "The event must end after it starts.").into());
        }
    }
    Ok(())
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    check_times(str_of(&input, "startsAt"), str_of(&input, "endsAt"))?;
    if let Some(id) = str_of(&input, "communityId").filter(|id| !id.is_empty()) {
        get_object(db, &place, "community", id, Find::default()).await?;
    }
    if let Some(id) = str_of(&input, "offerId").filter(|id| !id.is_empty()) {
        get_object(db, &place, "offer", id, Find::default()).await?;
    }
    let data = json!({
        "description": str_of(&input, "description").unwrap_or(""),
        "communityId": str_of(&input, "communityId"),
        "offerId": str_of(&input, "offerId"),
        "startsAt": iso_of(str_of(&input, "startsAt").unwrap_or("")),
        "endsAt": iso_of(str_of(&input, "endsAt").unwrap_or("")),
        "timeZone": input["timeZone"],
        "repeat": present(&input, "repeat").unwrap_or(Value::Null),
        "location": present(&input, "location").unwrap_or(json!({ "kind": "live" })),
        "recordingVideoIds": [],
        "cancelledOccurrences": [],
    });
    let name = name_of(str_of(&input, "name").unwrap_or(""), "name")?;
    let made = insert_object(db, &place, ctx.now(), NewObject { name: Some(name), status: Some("scheduled".to_owned()), ..NewObject::new("event", data) }).await?;
    log_object(&ctx, None, &made);
    plan_reminder(db, &made, None, ctx.now()).await?;
    Ok(event_out(&made))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = get_object(db, &place, "event", str_of(&input, "id").unwrap_or(""), Find { lock: true, ..Find::default() }).await?;
    let mut next: Map<String, Value> = before.data.as_object().cloned().unwrap_or_default();
    for key in ["description", "timeZone", "location"] {
        if let Some(v) = present(&input, key) {
            next.insert(key.to_owned(), v);
        }
    }
    if let (Some(starts), None) = (str_of(&input, "startsAt").and_then(date_parse), input.get("endsAt")) {
        let was = |key: &str| before.data.get(key).and_then(Value::as_str).and_then(date_parse);
        if let (Some(started), Some(ended)) = (was("startsAt"), was("endsAt")) {
            next.insert("endsAt".to_owned(), json!(iso(starts + ended - started)));
        }
    }
    for key in ["startsAt", "endsAt"] {
        if let Some(v) = str_of(&input, key) {
            next.insert(key.to_owned(), json!(iso_of(v)));
        }
    }
    if let Some(v) = input.get("repeat") {
        next.insert("repeat".to_owned(), v.clone());
    }
    check_times(next.get("startsAt").and_then(Value::as_str), next.get("endsAt").and_then(Value::as_str))?;
    let mut patch = ObjectPatch { data: Some(Value::Object(next)), ..ObjectPatch::default() };
    if let Some(name) = str_of(&input, "name") {
        patch.name = Some(name_of(name, "name")?);
    }
    if patch_holds(&before, &patch) {
        return Ok(kept(&ctx, event_out(&before)));
    }
    let after = update_object(db, &place, &before, ctx.now(), patch).await?;
    log_object(&ctx, Some(&before), &after);
    plan_reminder(db, &after, None, ctx.now()).await?;
    Ok(event_out(&after))
}

async fn cancel(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = get_object(db, &place, "event", str_of(&input, "id").unwrap_or(""), Find { lock: true, ..Find::default() }).await?;
    let occurrence = str_of(&input, "occurrence").map(iso_of);
    let patch = match &occurrence {
        Some(at) => {
            let mut cancelled = strings(before.data.get("cancelledOccurrences"));
            if date_parse(at).is_some_and(|at| cancelled_on(&before.data, at)) || before.status == "cancelled" {
                return Ok(kept(&ctx, event_out(&before)));
            }
            cancelled.push(at.clone());
            let mut data = before.data.as_object().cloned().unwrap_or_default();
            data.insert("cancelledOccurrences".to_owned(), json!(cancelled));
            ObjectPatch { data: Some(Value::Object(data)), ..ObjectPatch::default() }
        }
        None => {
            if before.status == "cancelled" {
                return Ok(kept(&ctx, event_out(&before)));
            }
            ObjectPatch { status: Some("cancelled".to_owned()), ..ObjectPatch::default() }
        }
    };
    let after = update_object(db, &place, &before, ctx.now(), patch).await?;
    log_object(&ctx, Some(&before), &after);
    crate::util::event(&ctx, "memberships.event.cancelled", None, json!({ "eventId": before.id, "occurrence": input.get("occurrence").cloned().unwrap_or(Value::Null) }));
    plan_tell(db, &before.id, "cancelled", occurrence, ctx.now()).await?;
    plan_reminder(db, &after, None, ctx.now()).await?;
    Ok(event_out(&after))
}

async fn rsvp(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    member_part(db, &place, "events").await?;
    let me = member_here(&ctx, db, &place).await?;
    let event = get_object(db, &place, "event", str_of(&input, "id").unwrap_or(""), Find::default()).await?;
    if !member_reaches(db, &place, &me, &event, ctx.now()).await? {
        return Err(not_found().into());
    }
    let was = one(
        db,
        "SELECT answer, reminders FROM membership_rsvps WHERE sub_account_id = $1 AND account_id = $2 AND event_id = $3 AND contact_id = $4",
        &[text(&place.sub_account_id), text(&place.account_id), text(&event.id), text(&me)],
    )
    .await?;
    let answer = str_of(&input, "answer").unwrap_or("").to_owned();
    let reminders = input.get("reminders").and_then(Value::as_bool).or_else(|| was.as_ref().and_then(|w| w.bool("reminders"))).unwrap_or(true);
    let out = json!({ "eventId": event.id, "answer": answer, "reminders": reminders });
    if let Some(w) = &was {
        if w.string("answer") == answer && w.bool("reminders") == Some(reminders) {
            return Ok(kept(&ctx, out));
        }
    }
    db.query(
        "INSERT INTO membership_rsvps (sub_account_id, account_id, event_id, contact_id, answer, reminders, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7)\n         ON CONFLICT (sub_account_id, account_id, event_id, contact_id) DO UPDATE SET answer = EXCLUDED.answer, reminders = EXCLUDED.reminders, updated_at = EXCLUDED.updated_at, version = membership_rsvps.version + 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(&event.id), text(&me), text(&answer), Param::from(reminders), at(ctx.now())],
    )
    .await?;
    let before = was.as_ref().map(|w| json_object(&json!({ "answer": w.string("answer"), "reminders": w.bool("reminders") })));
    ctx.activity.change(ChangeLine::new("membership-rsvp", event.id.clone(), before, Some(json_object(&json!({ "answer": answer, "reminders": reminders }))), was.as_ref().map(|_| 1), 1));
    Ok(out)
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = ctx.now();
    let mut events = list_objects(db, &place, "event", Default::default()).await?;
    if let Some(community) = input.get("communityId") {
        events.retain(|e| e.data.get("communityId").unwrap_or(&Value::Null) == community);
    }
    let mut zone: Option<String> = None;
    let mut answers: BTreeMap<String, String> = BTreeMap::new();
    if ctx.tenant.principal.kind == PrincipalKind::Member {
        member_part(db, &place, "events").await?;
        let me = member_here(&ctx, db, &place).await?;
        let mut reach = Vec::new();
        for e in events {
            if e.status == "scheduled" && member_reaches(db, &place, &me, &e, now).await? {
                reach.push(e);
            }
        }
        events = reach;
        answers = rows(
            db,
            "SELECT event_id, answer FROM membership_rsvps WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3",
            &[text(&place.sub_account_id), text(&place.account_id), text(&me)],
        )
        .await?
        .iter()
        .map(|r| (r.string("event_id"), r.string("answer")))
        .collect();
        zone = member_row(db, &place, &me, false).await?.and_then(|m| m.profile.get("timeZone").and_then(Value::as_str).map(str::to_owned));
    } else if input.get("includeCancelled") != Some(&Value::Bool(true)) {
        events.retain(|e| e.status == "scheduled");
    }
    let ids: Vec<String> = events.iter().map(|e| e.id.clone()).collect();
    let live = live_now(db, &place, &ids, &[]).await?;
    let mut out = Vec::new();
    for e in &events {
        let d = &e.data;
        let next = match next_occurrence(d, now) {
            None => Value::Null,
            Some((starts, ends)) => {
                let zone = zone.clone().unwrap_or_else(|| d.get("timeZone").and_then(Value::as_str).unwrap_or("").to_owned());
                let joinable = d["location"]["kind"] == "live" && now >= starts - JOIN_EARLY_MS && now < ends;
                json!({ "startsAt": iso(starts), "endsAt": iso(ends), "local": local_time(starts, &zone)?, "joinable": joinable })
            }
        };
        let mut row = event_out(e);
        row["next"] = next;
        row["answer"] = json!(answers.get(&e.id));
        row["liveSession"] = live.get(&e.id).cloned().unwrap_or(Value::Null);
        out.push(row);
    }
    Ok(json!({ "events": out }))
}

pub fn live_now_schema() -> Schema {
    z::object([("id", ID.clone()), ("title", z::string()), ("recording", z::boolean()), ("startedAt", instant())])
}

pub async fn live_now(db: &Db, place: &Place, event_ids: &[String], community_ids: &[String]) -> Result<BTreeMap<String, Value>, Error> {
    let mut out = BTreeMap::new();
    if event_ids.is_empty() && community_ids.is_empty() {
        return Ok(out);
    }
    let live = rows(
        db,
        "SELECT id, title, recording, event_id, community_id, started_at FROM membership_live_sessions\n      WHERE sub_account_id = $1 AND account_id = $2 AND status = 'live' AND (event_id = ANY ($3::uuid[]) OR community_id = ANY ($4::uuid[]))\n      ORDER BY started_at DESC, id DESC",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(event_ids), Param::array(community_ids)],
    )
    .await?;
    for s in &live {
        let session = json!({ "id": s.string("id"), "title": s.string("title"), "recording": s.bool("recording"), "startedAt": iso(ms_of(s, "started_at")) });
        if let Some(event_id) = s.str("event_id").filter(|id| event_ids.contains(id)) {
            out.entry(event_id).or_insert_with(|| session.clone());
        }
        if let Some(community_id) = s.str("community_id").filter(|id| community_ids.contains(id)) {
            out.entry(community_id).or_insert_with(|| session.clone());
        }
    }
    Ok(out)
}

struct SessionRow {
    id: String,
    community_id: Option<String>,
    event_id: Option<String>,
    room: String,
    title: String,
    status: String,
    host_user_id: String,
    recording: bool,
    recording_video_id: Option<String>,
    started_at: i64,
    ended_at: Option<i64>,
    version: i64,
}

impl SessionRow {
    fn from_row(r: &madops_base::db::Row) -> Self {
        Self {
            id: r.string("id"),
            community_id: r.str("community_id"),
            event_id: r.str("event_id"),
            room: r.string("room"),
            title: r.string("title"),
            status: r.string("status"),
            host_user_id: r.string("host_user_id"),
            recording: r.bool("recording").unwrap_or(false),
            recording_video_id: r.str("recording_video_id"),
            started_at: ms_of(r, "started_at"),
            ended_at: r.ms("ended_at"),
            version: big(r, "version"),
        }
    }
}

const SESSION_COLUMNS: &str = "id, community_id, event_id, room, title, status, host_user_id, recording, recording_started_at, recording_video_id, started_at, ended_at, version";

fn session_out_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("title", z::string()),
        ("status", z::enumeration(&["live", "ended"])),
        ("communityId", ID.clone().nullable()),
        ("eventId", ID.clone().nullable()),
        ("recording", z::boolean()),
        ("recordingVideoId", ID.clone().nullable()),
        ("startedAt", instant()),
        ("endedAt", instant().nullable()),
    ])
}

fn session_out(s: &SessionRow) -> Value {
    json!({
        "id": s.id,
        "title": s.title,
        "status": s.status,
        "communityId": s.community_id,
        "eventId": s.event_id,
        "recording": s.recording,
        "recordingVideoId": s.recording_video_id,
        "startedAt": iso(s.started_at),
        "endedAt": s.ended_at.map(iso),
    })
}

async fn session_row(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<SessionRow>, Error> {
    let sql = format!("SELECT {SESSION_COLUMNS} FROM membership_live_sessions WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}", if lock { "FOR UPDATE" } else { "" });
    Ok(one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?.map(|r| SessionRow::from_row(&r)))
}

fn log_session(ctx: &Ctx, before: Option<&SessionRow>, after: &SessionRow) {
    ctx.activity.change(ChangeLine::new(
        SESSION_LINE,
        after.id.clone(),
        before.map(|b| json_object(&json!({ "status": b.status, "recording": b.recording }))),
        Some(json_object(&json!({ "status": after.status, "recording": after.recording, "room": after.room }))),
        before.map(|b| b.version),
        after.version,
    ));
}

async fn plan_keep(ctx: &Ctx, db: &Db, session_id: &str, tries: f64, at_ms: i64) -> Result<(), Error> {
    let mut due = ScheduledEventInput::new(format!("{KEEP_DUE}:{session_id}"), KEEP_DUE, at_ms);
    due.data = Some(json_object(&json!({ "sessionId": session_id, "tries": num(tries) })));
    due.now = Some(ctx.now());
    due.tool = Some(KEEP_TOOL.to_owned());
    schedule_event(db, &due).await?;
    Ok(())
}

async fn admits(db: &Db, place: &Place, session: &SessionRow, contact_id: &str, at_ms: i64) -> Result<bool, Error> {
    if let Some(community) = session.community_id.as_deref().filter(|c| !c.is_empty()) {
        let opened = opened_for(db, place, contact_id, at_ms).await?;
        if in_group_of(db, place, community, contact_id, &opened).await? {
            return Ok(true);
        }
    }
    match session.event_id.as_deref().filter(|e| !e.is_empty()) {
        Some(event_id) => {
            let event = get_object(db, place, "event", event_id, Find::default()).await?;
            member_reaches(db, place, contact_id, &event, at_ms).await
        }
        None => Ok(false),
    }
}

async fn room_for(ctx: &Ctx, db: &Db, place: &Place, id: &str) -> Result<(SessionRow, String), Error> {
    let Some(session) = session_row(db, place, id, false).await?.filter(|s| s.status == "live") else { return Err(not_found().into()) };
    if ctx.tenant.principal.kind == PrincipalKind::Member {
        let me = member_here(ctx, db, place).await?;
        if !admits(db, place, &session, &me, ctx.now()).await? {
            return Err(forbidden(NOT_ADMITTED, None).into());
        }
        return Ok((session, shown_key("member", &me)));
    }
    let Some(user) = acting_user(&ctx.tenant) else { return Err(forbidden(NOT_ADMITTED, None).into()) };
    Ok((session, shown_key("user", &user)))
}

fn rooms_or_fail(own: &Deps) -> Result<Arc<dyn LiveRooms>, Error> {
    own.rooms().ok_or_else(|| invalid("communityId", "The live room service is not connected here, so a session cannot start.").into())
}

async fn fetch_recording(own: Arc<Deps>, place: Place, room: String) -> Result<Option<(String, i64)>, Error> {
    let rooms = rooms_or_fail(&own)?;
    let file = match rooms.recording_file(&room).await {
        None => None,
        Some(file) => file?,
    };
    let Some(file) = file.filter(|f| !f.is_empty()) else { return Ok(None) };
    let id = uuidv7();
    own.store.put(&source_key(&place.sub_account_id, &id), &file, "video/mp4").await?;
    Ok(Some((id, file.len() as i64)))
}

async fn fetch_outside(ctx: &Ctx, place: &Place, room: &str) -> Result<Option<(String, i64)>, Error> {
    let own = deps(ctx)?;
    let (place, room) = (place.clone(), room.to_owned());
    let stored = ctx
        .services
        .outside(
            Box::new(move |_| {
                Box::pin(async move {
                    Ok(match fetch_recording(own, place, room).await {
                        Ok(Some((id, size))) => json!({ "id": id, "sizeBytes": size }),
                        _ => Value::Null,
                    })
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::Reads) }),
        )
        .await?;
    Ok(stored.get("id").and_then(Value::as_str).map(|id| (id.to_owned(), stored.get("sizeBytes").and_then(Value::as_i64).unwrap_or(0))))
}

async fn recording_video(ctx: &Ctx, db: &Db, place: &Place, stored: (String, i64), name: &str) -> Result<VideoRow, Error> {
    let (id, size_bytes) = stored;
    let video = insert_video(db, place, ctx.now(), NewVideo { id, name: format!("{name} (recording)"), content_type: "video/mp4".to_owned(), size_bytes, uploaded_by: actor(ctx) }).await?;
    ctx.activity.change(ChangeLine::new(VIDEO_LINE, video.id.clone(), None, Some(json_object(&json!({ "name": video.name, "captions": [], "deletedAt": null }))), None, video.version));
    Ok(video)
}

async fn start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(host) = acting_user(&ctx.tenant) else { return Err(forbidden("A live session needs a host: a User, or an assistant acting for one.", None).into()) };
    require_staff(db, &place, &host, "communityId").await?;
    let community_id = str_of(&input, "communityId");
    let event_id = str_of(&input, "eventId");
    if community_id.is_none() && event_id.is_none() {
        return Err(invalid("communityId", "Name the group or the event the session is for.").into());
    }
    if let Some(id) = community_id.filter(|id| !id.is_empty()) {
        get_object(db, &place, "community", id, Find::default()).await?;
    }
    if let Some(id) = event_id.filter(|id| !id.is_empty()) {
        get_object(db, &place, "event", id, Find::default()).await?;
    }
    let own = deps(&ctx)?;
    let rooms = rooms_or_fail(&own)?;
    let room = format!("live-{}", uuidv7());
    let record = input.get("record") == Some(&Value::Bool(true));
    let metadata = BTreeMap::from([("subAccountId".to_owned(), place.sub_account_id.clone()), ("kind".to_owned(), "memberships-live".to_owned())]);
    let opened = async {
        rooms.create_room(&room, &metadata).await?;
        if record {
            rooms.recording(&room, true).await?;
        }
        Ok::<(), Error>(())
    }
    .await;
    if opened.is_err() {
        return Err(invalid("communityId", "The live room service could not start the session; try again in a moment. Nobody was told it began.").into());
    }
    let now = ctx.now();
    let sql = format!(
        "INSERT INTO membership_live_sessions (sub_account_id, account_id, id, community_id, event_id, room, title, status, host_user_id, recording, recording_started_at, started_at)\n         VALUES ($1, $2, $3, $4, $5, $6, $7, 'live', $8, $9, $10, $11) RETURNING {SESSION_COLUMNS}"
    );
    let title = name_of(str_of(&input, "title").unwrap_or(""), "title")?;
    let row = one(
        db,
        &sql,
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&uuidv7()),
            Param::from(community_id),
            Param::from(event_id),
            text(&room),
            text(&title),
            text(&host),
            Param::from(record),
            if record { at(now) } else { Param::Null },
            at(now),
        ],
    )
    .await?;
    let Some(row) = row.map(|r| SessionRow::from_row(&r)) else { return Err(Error::other("a new live session came back empty")) };
    log_session(&ctx, None, &row);
    crate::util::event(&ctx, "memberships.live.started", None, json!({ "sessionId": row.id, "communityId": row.community_id, "eventId": row.event_id }));
    let mut out = session_out(&row);
    out["joinToken"] = json!(rooms.token(&room, &format!("user:{host}"), None).await?);
    out["roomUrl"] = json!(own.rooms_url());
    Ok(out)
}

async fn join(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (session, identity) = room_for(&ctx, db, &place, str_of(&input, "id").unwrap_or("")).await?;
    let watch_only = session.event_id.is_some() && identity != shown_key("user", &session.host_user_id);
    let own = deps(&ctx)?;
    let join_token = rooms_or_fail(&own)?.token(&session.room, &identity, Some(if watch_only { RoomAccess::Watch } else { RoomAccess::Full })).await?;
    let mut out = session_out(&session);
    out["joinToken"] = json!(join_token);
    out["roomUrl"] = json!(own.rooms_url());
    out["recordingNotice"] = json!(session.recording);
    out["watchOnly"] = json!(watch_only);
    Ok(out)
}

async fn names(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (session, _) = room_for(&ctx, db, &place, str_of(&input, "id").unwrap_or("")).await?;
    let mut identities: Vec<String> = Vec::new();
    for identity in strings(input.get("identities")) {
        if !identities.contains(&identity) {
            identities.push(identity);
        }
    }
    let mut shown = Vec::new();
    for identity in &identities {
        let mut pieces = identity.split(':');
        let kind = pieces.next().unwrap_or("");
        let id = pieces.next().unwrap_or("");
        if !is_uuid(id) {
            continue;
        }
        if kind == "member" && is_member(member_row(db, &place, id, false).await?.as_ref()) && admits(db, &place, &session, id, ctx.now()).await? {
            shown.push(Shown::member(id));
        }
        if kind == "user" && (id == session.host_user_id || user_in_sub_account(db, &place, id).await?.ok) {
            shown.push(Shown::user(id));
        }
    }
    let named = shown_names(db, &place, &shown).await?;
    let people: Vec<Value> = identities.iter().map(|identity| json!({ "identity": identity, "name": named.get(identity).cloned().flatten() })).collect();
    Ok(json!({ "people": people }))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(session) = session_row(db, &place, str_of(&input, "id").unwrap_or(""), false).await? else { return Err(not_found().into()) };
    Ok(session_out(&session))
}

async fn end(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some(before) = session_row(db, &place, str_of(&input, "id").unwrap_or(""), true).await? else { return Err(not_found().into()) };
    if before.status == "ended" {
        return Ok(kept(&ctx, session_out(&before)));
    }
    let own = deps(&ctx)?;
    let rooms = rooms_or_fail(&own)?;
    if before.recording {
        let _ = rooms.recording(&before.room, false).await;
    }
    rooms.close(&before.room).await?;
    let sql = format!("UPDATE membership_live_sessions SET status = 'ended', ended_at = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {SESSION_COLUMNS}");
    let row = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(&before.id), at(ctx.now())]).await?;
    let Some(row) = row.map(|r| SessionRow::from_row(&r)) else { return Err(not_found().into()) };
    log_session(&ctx, Some(&before), &row);
    if before.recording {
        plan_keep(&ctx, db, &before.id, 0.0, ctx.now()).await?;
    }
    Ok(session_out(&row))
}

async fn keep_live(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| Ok(kept(&ctx, json!({ "videoId": null, "skipped": skipped })));
    if !take_due(db, str_of(&input, "eventId").unwrap_or("")).await? {
        return nothing("Not due, or taken already.");
    }
    let data = &input["data"];
    let tries = data.get("tries").and_then(Value::as_f64).unwrap_or(0.0);
    let Some(session_id) = data.get("sessionId").and_then(Value::as_str) else { return nothing("The event names no session.") };
    let Some(session) = session_row(db, &place, session_id, false).await?.filter(|s| s.status == "ended" && s.recording) else {
        return nothing("The session is not a recorded one that ended.");
    };
    if session.recording_video_id.is_some() {
        return nothing("Its recording is kept already.");
    }
    let last = tries + 1.0 >= KEEP_TRIES;
    if !last {
        plan_keep(&ctx, db, &session.id, tries + 1.0, ctx.now() + KEEP_EVERY_MS).await?;
    }
    let stored = fetch_outside(&ctx, &place, &session.room).await?;
    let db = db_of(&ctx)?;
    let Some(stored) = stored else {
        return nothing(if last { "The room service wrote no recording; asked for the last time." } else { "The recording is not written yet; asked again in a few minutes." });
    };
    let Some(locked) = session_row(db, &place, &session.id, true).await?.filter(|s| s.recording_video_id.is_none()) else {
        return nothing("Its recording is kept already.");
    };
    let video = recording_video(&ctx, db, &place, stored, &locked.title).await?;
    if let Some(event_id) = locked.event_id.as_deref().filter(|e| !e.is_empty()) {
        let event = get_object(db, &place, "event", event_id, Find { lock: true, ..Find::default() }).await?;
        let mut data = event.data.as_object().cloned().unwrap_or_default();
        let mut ids = strings(data.get("recordingVideoIds"));
        ids.push(video.id.clone());
        data.insert("recordingVideoIds".to_owned(), json!(ids));
        let after = update_object(db, &place, &event, ctx.now(), ObjectPatch { data: Some(Value::Object(data)), ..ObjectPatch::default() }).await?;
        log_object(&ctx, Some(&event), &after);
    }
    let sql = format!("UPDATE membership_live_sessions SET recording_video_id = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {SESSION_COLUMNS}");
    let row = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(&locked.id), text(&video.id)]).await?;
    let Some(row) = row.map(|r| SessionRow::from_row(&r)) else { return Err(not_found().into()) };
    log_session(&ctx, Some(&locked), &row);
    if !last {
        cancel_events(db, &format!("{KEEP_DUE}:{}", locked.id)).await?;
    }
    Ok(json!({ "videoId": video.id, "skipped": null }))
}

async fn import_recording(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let Some(stored) = fetch_outside(&ctx, &place, str_of(&input, "room").unwrap_or("")).await? else { return Ok(kept(&ctx, json!({ "video": null }))) };
    let name = name_of(str_of(&input, "name").unwrap_or(""), "name")?;
    let video = recording_video(&ctx, db_of(&ctx)?, &place, stored, &name).await?;
    Ok(json!({ "video": { "id": video.id, "name": video.name, "status": video.status } }))
}

async fn remind(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| Ok(kept(&ctx, json!({ "sent": 0, "skipped": skipped })));
    let record_id = str_of(&input, "recordId");
    let held = hold_attendees(db, &place, record_id, true).await?;
    if !take_due(db, str_of(&input, "eventId").unwrap_or("")).await? {
        return nothing("Not due, or taken already.");
    }
    let event = match record_id {
        None => None,
        Some(id) => find_object(db, &place, "event", id, Find::default()).await?,
    };
    let occurrence = input["data"].get("occurrence").and_then(Value::as_str);
    let (Some(event), Some(occurrence)) = (event, occurrence) else { return nothing("The event is gone.") };
    let occurrence_at = date_parse(occurrence);
    let zone = zone_of(&event.data);
    match occurrence_at {
        Some(at) if ctx.now() < day_before(at, zone) => {
            plan_reminder(db, &event, Some(at - 1), ctx.now()).await?;
            return Ok(json!({ "sent": 0, "skipped": "It came early, and is planned again for the day before." }));
        }
        Some(at) => plan_reminder(db, &event, Some(at), ctx.now()).await?,
        None => {
            cancel_events(db, &format!("{REMIND_DUE}:{}", event.id)).await?;
        }
    }
    let next = occurrence_at.and_then(|at| next_occurrence(&event.data, at - 1));
    let Some((starts, _)) = next.filter(|(s, _)| event.status == "scheduled" && occurrence_at.is_some_and(|at| date_of(*s, zone) == date_of(at, zone))) else {
        return nothing("The occurrence is cancelled or moved.");
    };
    if add_days(date_of(ctx.now(), zone).as_str(), 1).as_str() != date_of(starts, zone).as_str() {
        return nothing("It is no longer the day before.");
    }
    let going = going_to(db, &place, &event, ctx.now(), true, &held).await?;
    let name = event.name.clone();
    let sent = email_members(
        &ctx,
        db,
        &place,
        &event,
        &going,
        &format!("event-reminder-{}", str_of(&input, "eventId").unwrap_or("")),
        |language, when| (words::words(language, "server.portal.eventTomorrowSubject", &[("event", &name)]), words::words(language, "server.portal.eventTomorrow", &[("event", &name), ("when", when)])),
        Some(starts),
    )
    .await?;
    if sent == 0 {
        return nothing("No Member going wants a reminder.");
    }
    Ok(json!({ "sent": sent, "skipped": null }))
}

async fn tell(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| Ok(kept(&ctx, json!({ "sent": 0, "skipped": skipped })));
    let record_id = str_of(&input, "recordId");
    let held = hold_attendees(db, &place, record_id, false).await?;
    if !take_due(db, str_of(&input, "eventId").unwrap_or("")).await? {
        return nothing("Not due, or taken already.");
    }
    let event = match record_id {
        None => None,
        Some(id) => find_object(db, &place, "event", id, Find::default()).await?,
    };
    let change = match input["data"].get("change").and_then(Value::as_str) {
        Some("back-on") => Some("back-on"),
        Some("cancelled") => Some("cancelled"),
        _ => None,
    };
    let occurrence = input["data"].get("occurrence").and_then(Value::as_str).map(str::to_owned);
    let (Some(event), Some(change)) = (event, change) else { return nothing("The event is gone.") };
    let d = &event.data;
    let cancelled_now = event.status == "cancelled" || occurrence.as_deref().and_then(date_parse).is_some_and(|at| cancelled_on(d, at));
    if (change == "cancelled") != cancelled_now {
        return nothing("It changed back meanwhile.");
    }
    let starts_at = match &occurrence {
        Some(o) => date_parse(o),
        None => {
            let mut all = d.clone();
            all["cancelledOccurrences"] = json!([]);
            next_occurrence(&all, ctx.now()).map(|(s, _)| s).or_else(|| d.get("startsAt").and_then(Value::as_str).and_then(date_parse))
        }
    };
    let going = going_to(db, &place, &event, ctx.now(), false, &held).await?;
    let name = event.name.clone();
    let one_day = occurrence.is_some();
    let say = |language: &str, when: &str| {
        let (subject, lead) = match (change, one_day) {
            ("cancelled", true) => ("server.portal.eventCancelledSubject", "server.portal.eventCancelledOn"),
            ("cancelled", false) => ("server.portal.eventCancelledSubject", "server.portal.eventCancelled"),
            (_, true) => ("server.portal.eventBackSubject", "server.portal.eventBackOn"),
            (_, false) => ("server.portal.eventBackSubject", "server.portal.eventBack"),
        };
        (words::words(language, subject, &[("event", &name)]), words::words(language, lead, &[("event", &name), ("when", when)]))
    };
    let key = format!("event-{change}-{}", str_of(&input, "eventId").unwrap_or(""));
    let sent = email_members(&ctx, db, &place, &event, &going, &key, say, starts_at).await?;
    if sent == 0 {
        return nothing("No Member is going.");
    }
    Ok(json!({ "sent": sent, "skipped": null }))
}

async fn live_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut values = vec![text(&place.sub_account_id), text(&place.account_id)];
    let mut filter = if input.get("includeEnded") == Some(&Value::Bool(true)) { String::new() } else { "AND status = 'live'".to_owned() };
    if let Some(id) = str_of(&input, "communityId") {
        get_object(db, &place, "community", id, Find::default()).await?;
        values.push(text(id));
        filter.push_str(&format!(" AND community_id = ${}", values.len()));
    }
    if let Some(id) = str_of(&input, "eventId") {
        get_object(db, &place, "event", id, Find::default()).await?;
        values.push(text(id));
        filter.push_str(&format!(" AND event_id = ${}", values.len()));
    }
    let sql = format!("SELECT {SESSION_COLUMNS} FROM membership_live_sessions WHERE sub_account_id = $1 AND account_id = $2 {filter} ORDER BY started_at DESC, id LIMIT 200");
    let found = rows(db, &sql, &values).await?;
    let sessions: Vec<Value> = found.iter().map(|r| session_out(&SessionRow::from_row(r))).collect();
    Ok(json!({ "sessions": sessions }))
}

fn with_member() -> Vec<PrincipalKind> {
    [PRINCIPALS.as_slice(), MEMBER.as_slice()].concat()
}

pub fn tools() -> Vec<Tool> {
    let create_tool = record_tool(Tool {
        name: "memberships.events.create",
        title: "Schedule an event",
        description: "Schedules an event for a group or an Offer's holders, once or repeating, online in the live room or in person at a venue, at a time in a named time zone. Members see it at their own local time.",
        input: z::object([
            ("name", z::string().max(200)),
            ("description", z::string().max(10_000).optional()),
            ("communityId", ID.clone().optional()),
            ("offerId", ID.clone().optional()),
            ("startsAt", instant()),
            ("endsAt", instant()),
            ("timeZone", time_zone()),
            ("repeat", repeat().optional()),
            ("location", location().optional()),
        ]),
        output: event_out_schema(),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Create },
        copy: config_copy(),
        examples: vec![json!({ "name": "Q&A", "startsAt": "2026-11-12T18:00:00Z", "endsAt": "2026-11-12T19:00:00Z", "timeZone": "Europe/London", "repeat": { "every": "week" } })],
        handler: handler(create),
        ..Tool::default()
    });
    let update_tool = record_tool(Tool {
        name: "memberships.events.update",
        title: "Change an event",
        description: "Changes an event's name, description, times, time zone, repeat or place. A new start with no end keeps the event's length.",
        input: z::object([
            ("id", ID.clone()),
            ("name", z::string().max(200).optional()),
            ("description", z::string().max(10_000).optional()),
            ("startsAt", instant().optional()),
            ("endsAt", instant().optional()),
            ("timeZone", time_zone().optional()),
            ("repeat", repeat().nullable().optional()),
            ("location", location().optional()),
        ]),
        output: event_out_schema(),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Edit },
        copy: config_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID, "name": "Weekly Q&A" })],
        handler: handler(update),
        ..Tool::default()
    });
    let cancel_tool = record_tool(Tool {
        name: "memberships.events.cancel",
        title: "Cancel an event",
        description: "Cancels an event (or one occurrence of a repeating one, by its start), and Members who would attend are told. Undo puts it back, and those Members are told it is on again.",
        input: z::object([("id", ID.clone()), ("occurrence", instant().optional())]),
        output: event_out_schema(),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Edit },
        copy: config_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(cancel),
        ..Tool::default()
    });
    let answers = || z::enumeration(&["going", "maybe", "not-going"]);
    let rsvp_tool = record_tool(Tool {
        name: "memberships.events.rsvp",
        title: "Answer an event",
        description: "A Member says whether they are going to an event they may reach, and whether they want its reminders.",
        input: z::object([("id", ID.clone()), ("answer", answers()), ("reminders", z::boolean().optional())]),
        output: z::object([("eventId", ID.clone()), ("answer", answers()), ("reminders", z::boolean())]),
        tables: vec!["membership_rsvps"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("Answer again to change it."),
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Create },
        principals: MEMBER.to_vec(),
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID, "answer": "going" })],
        handler: handler(rsvp),
        ..Tool::default()
    });
    let list_tool = record_tool(Tool {
        name: "memberships.events.list",
        title: "List events",
        description: "Upcoming events: for a Member, those of their groups and Offers, each at its next start in the Member's own time zone (named), whether they may join now (an online one from 10 minutes before its start), the Member's own answer (answer), its past recordings, and the live session running for it now (join it with memberships.live.join); for staff, every event.",
        input: z::object([("communityId", ID.clone().optional()), ("includeCancelled", z::boolean().optional())]),
        output: z::object([(
            "events",
            z::array(event_out_schema().extend([
                ("next", z::object([("startsAt", instant()), ("endsAt", instant()), ("local", z::string()), ("joinable", z::boolean())]).nullable()),
                ("answer", answers().nullable()),
                ("liveSession", live_now_schema().nullable()),
            ])),
        )]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        principals: with_member(),
        copy: member_data(),
        examples: vec![json!({})],
        handler: handler(list),
        ..Tool::default()
    });
    let start_tool = record_tool(Tool {
        name: "memberships.live.start",
        title: "Go live",
        description: "A host starts a live session for a group's Members or an event's, in the live room service, recording it or not. Only the people the session admits can join. A start the room service refuses fails with a plain error and tells nobody the session began.",
        input: z::object([("title", z::string().max(200)), ("communityId", ID.clone().optional()), ("eventId", ID.clone().optional()), ("record", z::boolean().optional())]),
        output: session_out_schema().extend([("joinToken", z::string()), ("roomUrl", z::string().nullable())]),
        tables: vec!["membership_live_sessions"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("End the session with memberships.live.end."),
        not_shown_once: vec!["joinToken"],
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Edit },
        copy: member_data(),
        examples: vec![json!({ "title": "Studio live", "communityId": EXAMPLE_ID })],
        handler: handler(start),
        ..Tool::default()
    });
    let join_tool = record_tool(Tool {
        name: "memberships.live.join",
        title: "Join a live session",
        description: "A Member joins a live session the session admits (they are in its group, or may reach its event), and gets the room's address and a token for it; while it records, the answer says so, so the recording notice shows as they join. At an event, the host can present and attendees can watch and chat. In a community-only session everyone can participate. Staff join as themselves. Anyone else is refused.",
        input: z::object([("id", ID.clone())]),
        output: session_out_schema().extend([("joinToken", z::string()), ("roomUrl", z::string().nullable()), ("recordingNotice", z::boolean()), ("watchOnly", z::boolean())]),
        tables: vec![],
        answers_credential: Some(Some("a token that joins the live room as the caller")),
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        principals: with_member(),
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(join),
        ..Tool::default()
    });
    let names_tool = record_tool(Tool {
        name: "memberships.live.names",
        title: "Name the people in a live room",
        description: "The names a live session's room shows for the people in it, by their identity in the room (member:<Contact id> or user:<User id>, as memberships.live.join gives them): a Member's first and last name, a User's name, never an email, phone or other Contact field. Only people the session admits are named (its Members, and staff of the Sub-account); anyone else, or an identity of another form, answers null. Asked by whoever may join the room.",
        input: z::object([("id", ID.clone()), ("identities", z::array(z::string().max(100)).max(100))]),
        output: z::object([("people", z::array(z::object([("identity", z::string()), ("name", z::string().nullable())])))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        principals: with_member(),
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID, "identities": [format!("member:{EXAMPLE_ID}"), format!("user:{EXAMPLE_ID}")] })],
        handler: handler(names),
        ..Tool::default()
    });
    let get_tool = record_tool(Tool {
        name: "memberships.live.get",
        title: "Read a live session",
        description: "A live session as staff see it: whether it is live, whether it records, and the video its recording became.",
        input: z::object([("id", ID.clone())]),
        output: session_out_schema(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get),
        ..Tool::default()
    });
    let end_tool = record_tool(Tool {
        name: "memberships.live.end",
        title: "End a live session",
        description: "Ends a live session and closes its room. A recorded session's recording becomes a video in the one video service once the room service has written it (memberships.live.recordings.keep, moments later), processed like an upload, and is added to its event's recordings.",
        input: z::object([("id", ID.clone())]),
        output: session_out_schema(),
        tables: vec!["membership_live_sessions", "engine.scheduled_event"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A session that ended cannot be resumed; start another."),
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Edit },
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(end),
        ..Tool::default()
    });
    let keep_tool = record_tool(Tool {
        name: KEEP_TOOL,
        title: "Keep a live session's recording",
        description: "The platform's own job, once a recorded live session ended: fetches its recording from the room service, holding no database connection while it waits for the file, and keeps it as a video processed like an upload, added to the session and its event's recordings. A file not written yet is asked for again, a few minutes apart, for about an hour.",
        input: due_event(),
        output: z::object([("videoId", ID.clone().nullable()), ("skipped", z::string().nullable())]),
        tables: vec!["membership_live_sessions", "membership_videos", "membership_objects", "engine.scheduled_event"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("The video stays; send it to the trash with memberships.videos.delete."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Edit },
        copy: member_data(),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": KEEP_DUE, "recordKind": null, "recordId": null, "data": { "sessionId": EXAMPLE_ID, "tries": 0 }, "activityId": null, "occurredAt": "2026-11-09T09:00:00.000Z" })],
        handler: handler(keep_live),
        ..Tool::default()
    });
    let import_tool = record_tool(Tool {
        name: "memberships.videos.import-recording",
        title: "Keep a live room's recording as a video",
        description: "For the platform's job that keeps a closed webinar room's recording (and the tools that include it): the room's recording becomes a video of the Sub-account, processed like an upload (several stream qualities and a thumbnail by the sandboxed job), for lessons, posts and replays. It waits for the room service's file holding no database connection; a recording not written yet (or none) makes no video (video null), so the job asks again later.",
        input: z::object([("room", z::string().min(1).max(200)), ("name", z::string().max(200))]),
        output: z::object([("video", z::object([("id", ID.clone()), ("name", z::string()), ("status", z::enumeration(&["uploading", "processing", "ready", "failed"]))]).nullable())]),
        tables: vec!["membership_videos"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("The video stays; send it to the trash with memberships.videos.delete."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Create },
        copy: member_data(),
        examples: vec![json!({ "room": "webinar-0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b", "name": "Spring webinar" })],
        handler: handler(import_recording),
        ..Tool::default()
    });
    let remind_tool = record_tool(Tool {
        name: REMIND_TOOL,
        title: "Remind an event's Members",
        description: "The platform's own job, a day before an event's occurrence: emails each Member going who kept its reminders on, at their own local time, in its own informational category (portal events) they can turn off; then plans the next occurrence's. A cancelled event or occurrence, or a Member who no longer reaches it, gets none.",
        input: due_event(),
        output: z::object([("sent", z::number().int()), ("skipped", z::string().nullable())]),
        tables: vec!["messages", "engine.scheduled_event"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A message sent cannot be taken back."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        copy: member_data(),
        platform_calls: [&["conversations.send"], PORTAL_URL_CALLS.as_slice()].concat(),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": REMIND_DUE, "recordKind": EVENT_LINE, "recordId": EXAMPLE_ID, "data": { "occurrence": "2026-11-12T18:00:00.000Z" }, "activityId": null, "occurredAt": "2026-11-11T18:00:00.000Z" })],
        handler: handler(remind),
        ..Tool::default()
    });
    let tell_tool = record_tool(Tool {
        name: TELL_TOOL,
        title: "Tell an event's Members it changed",
        description: "The platform's own job, once an event or one of its occurrences is cancelled, or put back by undo: emails each Member going (or who may go) that it is cancelled, or on again, at their own local time. Nothing when it changed back meanwhile.",
        input: due_event(),
        output: z::object([("sent", z::number().int()), ("skipped", z::string().nullable())]),
        tables: vec!["messages"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A message sent cannot be taken back."),
        principals: vec![PrincipalKind::System],
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        copy: member_data(),
        platform_calls: [&["conversations.send"], PORTAL_URL_CALLS.as_slice()].concat(),
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": TELL_DUE, "recordKind": EVENT_LINE, "recordId": EXAMPLE_ID, "data": { "change": "cancelled", "occurrence": null }, "activityId": null, "occurredAt": "2026-11-11T18:00:00.000Z" })],
        handler: handler(tell),
        ..Tool::default()
    });
    let live_list_tool = record_tool(Tool {
        name: "memberships.live.list",
        title: "List live sessions",
        description: "Live sessions as staff see them, newest first: those live now unless includeEnded, for one group or event when named, each with whether it records and the video its recording became.",
        input: z::object([("communityId", ID.clone().optional()), ("eventId", ID.clone().optional()), ("includeEnded", z::boolean().optional())]),
        output: z::object([("sessions", z::array(session_out_schema()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::View },
        copy: member_data(),
        examples: vec![json!({}), json!({ "includeEnded": true })],
        handler: handler(live_list),
        ..Tool::default()
    });
    vec![create_tool, update_tool, cancel_tool, rsvp_tool, list_tool, start_tool, get_tool, live_list_tool, join_tool, names_tool, end_tool, keep_tool, import_tool, remind_tool, tell_tool]
}
