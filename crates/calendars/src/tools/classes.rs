// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashSet};

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::js::{date_parse, truthy};
use madops_base::json::iso_ms;
use madops_base::record::access::require_staff;
use madops_base::record::country::user_time_zones;
use madops_base::record::{Place, db_of, forbidden, invalid, json_object, not_found, place_of, place_zone, rows, text};
use madops_base::shared::wall_clock::known_time_zone;
use madops_base::tool::{Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::availability::{FitOptions, Range, Team, fits, gone_from, handed_over, is_class, live, occurrence_of, occurrences_read, only_who_is_here, slots, teams_of};
use crate::booking::{BOOKING_COLUMNS, BookingRow, Versioned, booked_contacts, calendar_zone, load_booking, log_booking, record_version, sees_amounts, staff_names, take_under_contact, visible_only, with_notices};
use crate::calendar::durations_of;
use crate::defs;
use crate::schemas::{booked_contact, id, instant, local_date, money};
use crate::sight::{hidden_calendars, told_too};
use crate::store::{Find, Obj, find_object, insert_object, kinds, list_objects, lock_keys, log_object, save_object};
use crate::time::{Clock, add_days, days_between, resolve_local, spoken_clock};
use crate::tools::blocks::{MAX_LIST_DAYS, block_off};
use crate::tools::calendars::live_calendar;
use crate::tools::bookings::{back_with_class, cancel_booking, raise, setting_of, strings_of, update_booking, visit_rows};
use crate::tools::common::str_of;
use crate::tools::elsewhere::{Timed, recheck_clashes_elsewhere};

#[derive(Clone)]
struct Person {
    row: BookingRow,
    date: Option<String>,
    status: String,
}

struct Class {
    start: i64,
    end: i64,
    user_ids: Vec<String>,
    taken: i64,
    people: Vec<Person>,
}

async fn classes_in(ctx: &Ctx, db: &Db, place: &Place, cal: &Obj, from: i64, to: i64) -> Result<Vec<Class>, Error> {
    let handed = handed_over(db, place, from, to).await?;
    let sql = format!(
        "SELECT {BOOKING_COLUMNS} FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND calendar_id = $3 AND {}
       AND start_at < $5 AND coalesce(series_end_at, CASE WHEN recurrence IS NULL THEN end_at ELSE 'infinity'::timestamptz END) > $4
     ORDER BY created_at, id",
        live()
    );
    let found = rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(&cal.id), text(&iso_ms(from)), text(&iso_ms(to))]).await?;
    let mut classes: BTreeMap<(i64, i64), Class> = BTreeMap::new();
    for row in found.iter().map(BookingRow::from_row) {
        for o in occurrences_read(&row.occurrence_source(), Some(Range { from: Some(from), to: Some(to) }))? {
            if o.cancelled || o.start < from || o.start >= to {
                continue;
            }
            let class = classes.entry((o.start, o.end)).or_insert_with(|| Class {
                start: o.start,
                end: o.end,
                user_ids: handed.get(&(cal.id.clone(), o.start)).unwrap_or(&row.user_ids).clone(),
                taken: 0,
                people: Vec::new(),
            });
            class.taken += row.seats;
            class.people.push(Person { row: row.clone(), date: o.original_date, status: o.status });
        }
    }
    let ahead = from.max(ctx.now());
    if cal.data.get("active") == Some(&Value::Bool(true)) && ahead < to {
        let mut data = cal.data.clone();
        only_who_is_here(db, place, &mut data).await?;
        let mut setting = setting_of(ctx, db, place, &cal.id, &data, ahead, to, ctx.now(), &[]).await?;
        setting.window = false;
        setting.rules.notice_minutes = 0;
        let teams = teams_of(&data, None, None);
        let minutes = durations_of(&data).first().and_then(Value::as_i64).unwrap_or(60);
        let open = slots(&setting, &teams, ahead, to, minutes, 1)?;
        if open.windows(2).all(|two| two[1].start >= two[0].end) {
            for slot in open {
                let user_ids = match handed.get(&(cal.id.clone(), slot.start)) {
                    Some(users) => users.clone(),
                    None if teams.iter().any(|team| team.user_ids != slot.team.user_ids) => Vec::new(),
                    None => slot.team.user_ids,
                };
                classes.entry((slot.start, slot.end)).or_insert(Class { start: slot.start, end: slot.end, user_ids, taken: 0, people: Vec::new() });
            }
        }
    }
    Ok(classes.into_values().collect())
}

fn told_of(person: &Person) -> Value {
    let last = person.row.notices.as_array().into_iter().flatten().rev().find(|n| {
        let of = n.get("items").and_then(Value::as_array).and_then(|items| items.first()).and_then(|i| str_of(i, "date"));
        n.get("class").is_some() && of == person.date.as_deref()
    });
    last.map_or(Value::Null, |n| json!({ "status": n["status"], "why": n["why"] }))
}

async fn classes_out(ctx: &Ctx, db: &Db, place: &Place, classes: &[(&Obj, Class)]) -> Result<Vec<Value>, Error> {
    let mut asked = HashSet::new();
    let booked = classes.iter().flat_map(|(_, class)| &class.people).filter(|p| asked.insert(&p.row.id)).map(|p| p.row.clone()).collect();
    let shown = visible_only(ctx, db, place, booked).await?;
    let seen: HashSet<&String> = shown.iter().map(|r| &r.id).collect();
    let contacts = booked_contacts(ctx, db, place, &shown).await?;
    let person = |p: &Person| json!({ "bookingId": p.row.id, "occurrenceDate": p.date, "contactId": p.row.contact_id, "contact": contacts.get(&p.row.id), "status": p.status, "seats": p.row.seats, "bookedFor": p.row.booked_for, "told": told_of(p) });
    let out = |(cal, class): &(&Obj, Class)| {
        json!({
            "calendarId": cal.id,
            "name": str_of(&cal.data, "name"),
            "start": iso_ms(class.start),
            "end": iso_ms(class.end),
            "userIds": class.user_ids,
            "seats": cal.data["seats"],
            "taken": class.taken,
            "people": class.people.iter().filter(|p| seen.contains(&p.row.id)).map(person).collect::<Vec<_>>(),
        })
    };
    Ok(classes.iter().map(out).collect())
}

async fn class_out(ctx: &Ctx, db: &Db, place: &Place, cal: &Obj, class: Class) -> Result<Value, Error> {
    Ok(classes_out(ctx, db, place, &[(cal, class)]).await?.remove(0))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (first, last) = (str_of(&input, "from").unwrap_or(""), str_of(&input, "to").unwrap_or(""));
    if last < first {
        return Err(invalid("to", "The range ends before it starts.").into());
    }
    if days_between(first, last) > MAX_LIST_DAYS {
        return Err(invalid("to", format!("List at most {MAX_LIST_DAYS} days at a time.")).into());
    }
    let business = place_zone(db, &place).await?;
    let zone = str_of(&input, "timeZone").unwrap_or(&business);
    let from = resolve_local(first, "00:00", zone, None).at;
    let to = resolve_local(&add_days(last, 1), "00:00", zone, None).at;
    let user_ids = strings_of(input.get("userIds"));
    let calendar_ids = strings_of(input.get("calendarIds"));
    let calendars = list_objects(db, &place, kinds::CALENDAR, Some(false), Some(&calendar_ids).filter(|ids| !ids.is_empty()).map(Vec::as_slice)).await?;
    let hidden = hidden_calendars(&ctx, db, &place).await?;
    let mut found = Vec::new();
    for cal in &calendars {
        if !is_class(&cal.data) {
            continue;
        }
        let pool = strings_of(cal.data["assignment"].get("userIds"));
        for class in classes_in(&ctx, db, &place, cal, from, to).await? {
            let whose = if class.user_ids.is_empty() { &pool } else { &class.user_ids };
            if (user_ids.is_empty() || whose.iter().any(|u| user_ids.contains(u))) && (!hidden.contains(&cal.id) || takes(&ctx, &class)) {
                found.push((cal, class));
            }
        }
    }
    found.sort_by_key(|(_, class)| class.start);
    Ok(json!({ "classes": classes_out(&ctx, db, &place, &found).await? }))
}

fn takes(ctx: &Ctx, class: &Class) -> bool {
    let me = ctx.visibility.viewer_id.as_ref();
    me.is_some_and(|me| class.user_ids.contains(me) || class.people.iter().any(|p| p.row.user_ids.contains(me)))
}

async fn seen_class(ctx: &Ctx, db: &Db, place: &Place, input: &Value) -> Result<(Obj, Option<Class>), Error> {
    let cal = live_calendar(db, place, str_of(input, "calendarId").unwrap_or(""), false).await?;
    let start = str_of(input, "start").and_then(date_parse).unwrap_or(0);
    let class = if is_class(&cal.data) { classes_in(ctx, db, place, &cal, start, start + 1).await?.into_iter().next() } else { None };
    if !class.as_ref().is_some_and(|class| takes(ctx, class)) && hidden_calendars(ctx, db, place).await?.contains(&cal.id) {
        return Err(not_found().into());
    }
    Ok((cal, class))
}

fn no_class() -> Error {
    invalid("start", "No class starts then.").into()
}

async fn class_to_change(ctx: &Ctx, db: &Db, place: &Place, input: &Value, users: &[String]) -> Result<(Obj, Option<Class>), Error> {
    let (cal, _) = seen_class(ctx, db, place, input).await?;
    if !is_class(&cal.data) {
        return Err(invalid("calendarId", "This Calendar takes one person at a time, so it has no classes: move or cancel the appointment itself.").into());
    }
    let start = str_of(input, "start").and_then(date_parse).unwrap_or(0);
    let mut held: HashSet<String> = HashSet::new();
    for keys in [false, true] {
        if keys {
            let mut all = vec![cal.id.clone()];
            all.extend(users.iter().cloned());
            lock_keys(db, &all).await?;
        }
        let Some(class) = classes_in(ctx, db, place, &cal, start, start + 1).await?.into_iter().next() else { break };
        let mut ids: Vec<String> = class.people.iter().map(|p| p.row.id.clone()).collect();
        ids.sort();
        for id in ids {
            if held.insert(id.clone()) {
                take_under_contact(db, place, &id, true).await?;
            }
        }
    }
    let Some(class) = classes_in(ctx, db, place, &cal, start, start + 1).await?.into_iter().next() else { return Ok((cal, None)) };
    refuse_unless_changeable(ctx, db, place, &class).await?;
    Ok((cal, Some(class)))
}

async fn refuse_unless_changeable(ctx: &Ctx, db: &Db, place: &Place, class: &Class) -> Result<(), Error> {
    if class.end <= ctx.now() {
        return Err(invalid("start", "That class is over.").into());
    }
    let seen = visible_only(ctx, db, place, class.people.iter().map(|p| p.row.clone()).collect()).await?.len();
    if seen < class.people.len() {
        return Err(forbidden("You do not see everyone in this class, so you cannot change it for them. Ask someone who does.", None).into());
    }
    Ok(())
}

fn told_by(cal: &Value, own: &str) -> Vec<String> {
    let messages = Some(&cal[own]).filter(|own| truthy(own)).unwrap_or(&cal["confirmations"]);
    messages.as_array().into_iter().flatten().filter_map(|m| str_of(m, "channel").map(str::to_owned)).collect()
}

async fn called_off_by(ctx: &Ctx, cal: &Value) -> Result<Vec<String>, Error> {
    let mut by = told_by(cal, "cancellationMessages");
    if !by.is_empty() {
        by.push("email".to_owned());
        let numbers = ctx.tools().call("channel-accounts.list", json!({ "channel": "sms" })).await?.into_result()?;
        let texts = |a: &Value| a["abilities"].as_array().is_some_and(|can| can.iter().any(|c| c == "sms")) && matches!(str_of(a, "status"), Some("healthy" | "failing"));
        if numbers["channelAccounts"].as_array().is_some_and(|all| all.iter().any(texts)) {
            by.push("sms".to_owned());
        }
    }
    Ok(by)
}

async fn untold(ctx: &Ctx, mut channels: Vec<String>, people: &[Person]) -> Result<Vec<Value>, Error> {
    channels.sort_unstable();
    channels.dedup();
    let ids: Vec<&str> = people.iter().map(|p| p.row.contact_id.as_str()).collect();
    let mut why: BTreeMap<String, Option<String>> = ids.iter().map(|id| ((*id).to_owned(), Some("This Calendar sends no messages.".to_owned()))).collect();
    for channel in channels {
        for some in ids.chunks(1000) {
            let asked = json!({ "contactIds": some, "channel": channel, "purpose": "informational:bookings", "ai": false });
            let answer = ctx.tools().call("consent.check.many", asked).await?.into_result()?;
            for decision in answer["decisions"].as_array().into_iter().flatten() {
                let Some(reason) = str_of(decision, "contactId").and_then(|id| why.get_mut(id)) else { continue };
                if reason.is_some() {
                    *reason = if decision["allowed"] == true { None } else { str_of(decision, "message").map(str::to_owned) };
                }
            }
        }
    }
    Ok(why.into_iter().filter_map(|(id, why)| why.map(|why| json!({ "contactId": id, "why": why }))).collect())
}

async fn tell_staff(ctx: &Ctx, kind: &str, cal: &Obj, class: &Class, now_with: &[String], title: String) -> Result<(), Error> {
    let mut told = now_with.to_vec();
    told.extend(class.user_ids.iter().cloned().chain(told_too(ctx, cal).await?).filter(|id| !now_with.contains(id)));
    told.sort();
    told.dedup();
    let zone = calendar_zone(&cal.data, "UTC");
    let own = user_time_zones(db_of(ctx)?, &ctx.tenant.account_id, &told).await?;
    let words = |zone: &str, clock: Clock| format!("{} · {} booked", spoken_clock(class.start, zone, true, clock), class.taken);
    let by_user: Map<String, Value> = own.iter().filter(|(_, z)| **z != zone).map(|(user, z)| (user.clone(), json!({ "body": words(z, Clock::H12), "body24h": words(z, Clock::H24) }))).collect();
    let mut data = json!({
        "calendarId": cal.id,
        "start": iso_ms(class.start),
        "end": iso_ms(class.end),
        "userIds": now_with,
        "previousUserIds": class.user_ids,
        "bookingIds": class.people.iter().map(|p| p.row.id.as_str()).collect::<Vec<_>>(),
    });
    if !told.is_empty() || truthy(&cal.data["notifyStaff"]) {
        data["notify"] = json!({ "userIds": told, "module": "calendars", "kind": "booking.new", "recordKind": format!("class:{}", iso_ms(class.start)), "recordId": cal.id, "title": title, "body": words(&zone, Clock::H12), "body24h": words(&zone, Clock::H24), "byUser": by_user });
    }
    ctx.activity.event(BusinessEventInput::new(kind, json_object(&data)));
    Ok(())
}

fn change_out(class: Value, people: usize, not_told: Vec<Value>) -> Value {
    let mut out = class;
    out["telling"] = json!(people - not_told.len());
    out["notTold"] = Value::Array(not_told);
    out
}

fn told_first(telling: &[Person], person: &Person) -> usize {
    if telling.first().is_some_and(|first| first.row.id == person.row.id) { telling.len() } else { 0 }
}

async fn hand_over(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = ctx.now();
    seen_class(&ctx, db, &place, &input).await?;
    let mut users: Vec<String> = Vec::new();
    for user in strings_of(input.get("userIds")) {
        if !users.contains(&user) {
            require_staff(db, &place, &user, "userIds").await?;
            users.push(user);
        }
    }
    if !gone_from(db, &place, &users).await?.is_empty() {
        return Err(invalid("userIds", "Hand the class to someone who works in this Sub-account.").into());
    }
    let (cal, found) = class_to_change(&ctx, db, &place, &input, &users).await?;
    let class = found.ok_or_else(no_class)?;
    if class.user_ids == users {
        let out = class_out(&ctx, db, &place, &cal, class).await?;
        return Ok(kept(&ctx, change_out(out, 0, Vec::new())));
    }
    let own: Vec<String> = class.people.iter().map(|p| p.row.id.clone()).collect();
    for user in &users {
        let alone = std::slice::from_ref(user);
        let mut data = cal.data.clone();
        data["assignment"] = json!({ "mode": "one", "userIds": alone });
        let mut setting = setting_of(&ctx, db, &place, &cal.id, &data, class.start, class.end, now, &own).await?;
        setting.by_hand = true;
        setting.window = false;
        setting.handed.insert(class.start, alone.to_vec());
        if !class.user_ids.contains(user) && !fits(&setting, &Team { user_ids: alone.to_vec(), resource_ids: Vec::new() }, class.start, class.end, 1, FitOptions::default()).ok {
            let name = staff_names(db, alone).await?.unwrap_or_else(|| "That person".to_owned());
            return Err(invalid("userIds", format!("{name} is busy then, with another appointment or time blocked off.")).into());
        }
    }
    let with = staff_names(db, &users).await?.unwrap_or_default();
    let name = str_of(&cal.data, "name").unwrap_or("").to_owned();

    let kept_as = rows(
        db,
        "SELECT id FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND data->>'calendarId' = $4 AND data->>'start' = $5 AND deleted_at IS NULL",
        &[text(&place.sub_account_id), text(&place.account_id), text(kinds::HANDOVER), text(&cal.id), text(&iso_ms(class.start))],
    )
    .await?;
    let before = match kept_as.first() {
        Some(row) => find_object(db, &place, kinds::HANDOVER, &row.string("id"), Find { lock: true, trash: false }).await?,
        None => None,
    };
    let data = json!({ "name": name, "calendarId": cal.id, "start": iso_ms(class.start), "end": iso_ms(class.end), "userIds": users });
    let after = match &before {
        Some(before) => save_object(db, &place, before, &data).await?,
        None => insert_object(db, &place, kinds::HANDOVER, &new_id(), &data, None).await?,
    };
    log_object(&ctx, before.as_ref(), &after);

    let telling: Vec<Person> = class.people.iter().filter(|p| p.row.status != "held").cloned().collect();
    let mut told = Vec::new();
    for person in &class.people {
        let Some(row) = load_booking(db, &place, &person.row.id).await? else { continue };
        let was = Versioned { version: record_version(db, &place, &row.id).await?, row };
        let mut next = was.row.clone();
        if next.recurrence.is_none() {
            next.user_ids = users.clone();
        }
        if next.status != "held" {
            let item = json!({ "date": person.date, "start": iso_ms(class.start), "previousStart": iso_ms(class.start) });
            let first = class.user_ids.is_empty() && was.row.user_ids.is_empty();
            if !first {
                told.push(person.clone());
            }
            next.notices = Value::Array(with_notices(&next.notices, vec![json!({ "kind": "handed", "items": [item], "class": told_first(&telling, person), "staffOnly": first })], now));
        }
        let saved = update_booking(db, &place, &next, now).await?;
        log_booking(&ctx, Some(&was), &saved)?;
        let data = json!({ "bookingId": next.id, "calendarId": cal.id, "contactId": next.contact_id, "start": iso_ms(class.start), "end": iso_ms(class.end), "occurrenceDate": person.date, "userIds": users });
        raise(&ctx, "calendars.booking.handed-over", &next.id, data);
    }
    let was = Timed { start_at: class.start, end_at: class.end, user_ids: &class.user_ids, recurrence: None, exceptions: &[] };
    recheck_clashes_elsewhere(&ctx, db, &place, &was, now).await?;
    tell_staff(&ctx, "calendars.class.handed-over", &cal, &class, &users, format!("{name} is now with {with}")).await?;

    let not_told = untold(&ctx, told_by(&cal.data, "none"), &told).await?;
    let changed = classes_in(&ctx, db, &place, &cal, class.start, class.start + 1).await?.into_iter().next().unwrap_or(class);
    Ok(change_out(class_out(&ctx, db, &place, &cal, changed).await?, told.len(), not_told))
}

async fn cancelled_before(db: &Db, place: &Place, cal: &Obj, start: i64) -> Result<Option<Class>, Error> {
    let found = rows(
        db,
        "SELECT data->>'end' AS until FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND deleted_at IS NULL
       AND data->>'calendarId' = $4 AND (data->>'start')::timestamptz = $5::timestamptz LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(kinds::BLOCK), text(&cal.id), text(&iso_ms(start))],
    )
    .await?;
    let end = found.first().and_then(|row| date_parse(&row.string("until")));
    Ok(end.map(|end| Class { start, end, user_ids: Vec::new(), taken: 0, people: Vec::new() }))
}

async fn cancel(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (cal, found) = class_to_change(&ctx, db, &place, &input, &[]).await?;
    let Some(class) = found else {
        let off = cancelled_before(db, &place, &cal, str_of(&input, "start").and_then(date_parse).unwrap_or(0)).await?.ok_or_else(no_class)?;
        return Ok(kept(&ctx, change_out(class_out(&ctx, db, &place, &cal, off).await?, 0, Vec::new())));
    };
    let telling: Vec<Person> = class.people.iter().filter(|p| p.row.status != "held").cloned().collect();
    for person in &class.people {
        let mut asked = json!({ "id": person.row.id });
        for (key, value) in [("occurrenceDate", person.date.as_deref()), ("reason", str_of(&input, "reason"))] {
            if let Some(value) = value {
                asked[key] = json!(value);
            }
        }
        cancel_booking(asked, &ctx, Some(told_first(&telling, person))).await?;
    }
    let name = str_of(&cal.data, "name").unwrap_or("").to_owned();
    let zone = calendar_zone(&cal.data, "UTC");
    let title: String = format!("{name} cancelled").chars().take(200).collect();
    block_off(&json!({ "title": title, "calendarId": cal.id, "start": iso_ms(class.start), "end": iso_ms(class.end), "timeZone": zone }), &ctx).await?;
    tell_staff(&ctx, "calendars.class.cancelled", &cal, &class, &class.user_ids, format!("{name} is cancelled")).await?;
    let not_told = untold(&ctx, called_off_by(&ctx, &cal.data).await?, &telling).await?;
    let gone = Class { start: class.start, end: class.end, user_ids: class.user_ids.clone(), taken: 0, people: Vec::new() };
    Ok(change_out(class_out(&ctx, db, &place, &cal, gone).await?, telling.len(), not_told))
}

async fn cancel_preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (cal, found) = seen_class(&ctx, db, &place, &input).await?;
    let class = found.ok_or_else(no_class)?;
    refuse_unless_changeable(&ctx, db, &place, &class).await?;
    let telling: Vec<Person> = class.people.iter().filter(|p| p.row.status != "held").cloned().collect();
    let not_told = untold(&ctx, called_off_by(&ctx, &cal.data).await?, &telling).await?;
    let (mut refunds, mut back, mut currency) = (0, 0.0, None);
    let mut visits = HashSet::new();
    for person in &telling {
        let (visit, on) = (person.row.visit_id.as_deref(), person.date.as_deref());
        if on.is_none() && visit.is_some_and(|visit| !visits.insert(visit)) {
            continue;
        }
        let mut going = Vec::new();
        for other in class.people.iter().filter(|p| p.row.id == person.row.id || (visit.is_some() && p.row.visit_id.as_deref() == visit)) {
            going.extend(visit_rows(db, &place, &other.row).await?.unwrap_or_else(|| vec![other.row.clone()]));
        }
        let on = on.map(|date| occurrence_of(&person.row.occurrence_source(), Some(date))).transpose()?.flatten();
        if let Some((sum, of)) = back_with_class(&ctx, db, &place, &cal.data, &person.row, on.as_ref(), &going).await? {
            refunds += 1;
            back += sum;
            currency = Some(of);
        }
    }
    let sees = sees_amounts(&ctx, &place).await?;
    let refund = currency.filter(|_| sees).map(|currency| json!({ "amountMicros": back as i64, "currency": currency }));
    Ok(json!({ "telling": telling.len() - not_told.len(), "notTold": not_told, "refunds": refunds, "refund": refund }))
}

fn class_fields() -> Schema {
    z::object([
        ("calendarId", id()),
        ("name", z::string()),
        ("start", instant()),
        ("end", instant()),
        ("userIds", z::array(id()).describe("Who takes it; empty while the Calendar has yet to pick one of several people.")),
        ("seats", z::number().int()),
        ("taken", z::number().int()),
        (
            "people",
            z::array(z::object([
                ("bookingId", id()),
                ("occurrenceDate", local_date().nullable().describe("Which occurrence of a series this is; give it with the appointment's id to change only this one.")),
                ("contactId", id()),
                ("contact", booked_contact()),
                ("status", z::string()),
                ("seats", z::number().int()),
                ("bookedFor", z::string().nullable().describe("Who comes, when it is not the Contact.")),
                (
                    "told",
                    z::object([("status", z::enumeration(&["queued", "sent", "failed"])), ("why", z::string().nullable().optional())])
                        .nullable()
                        .describe("Whether they were told of the last hand-over; null when there was none."),
                ),
            ]))
            .describe("Everyone booked in it whom the caller may see."),
        ),
    ])
}

fn changed_fields() -> Schema {
    class_fields().extend([
        ("telling", z::number().int().describe("How many people are being told, once each.")),
        ("notTold", z::array(z::object([("contactId", id()), ("why", z::string())])).describe("Who is booked but cannot be told, and why.")),
    ])
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            input: z::object([
                ("from", local_date()),
                ("to", local_date()),
                ("timeZone", known_time_zone().optional().describe("The zone the dates are days in; the Sub-account's own when absent.")),
                ("calendarIds", z::array(id()).max(200).optional()),
                ("userIds", z::array(id()).max(200).optional()),
            ]),
            output: z::object([("classes", z::array(class_fields()))]),
            handler: handler(list),
            ..defs::calendars_classes_list()
        },
        Tool {
            input: z::object([("calendarId", id()), ("start", instant()), ("userIds", z::array(id()).min(1).max(20).describe("Who takes the class now, in place of whoever did."))]),
            output: changed_fields(),
            handler: handler(hand_over),
            ..defs::calendars_classes_hand_over()
        },
        Tool {
            input: z::object([("calendarId", id()), ("start", instant()), ("reason", z::string().max(500).optional())]),
            output: changed_fields(),
            handler: handler(cancel),
            ..defs::calendars_classes_cancel()
        },
        Tool {
            input: z::object([("calendarId", id()), ("start", instant())]),
            output: z::object([
                ("telling", z::number().int().describe("How many people would be told.")),
                ("notTold", z::array(z::object([("contactId", id()), ("why", z::string())])).describe("Who is booked but cannot be told, and why.")),
                ("refunds", z::number().int().describe("How many people would get their money back.")),
                ("refund", money().nullable().describe("How much goes back in all; null when nothing does, or without the right to view payments.")),
            ]),
            handler: handler(cancel_preview),
            ..defs::calendars_classes_cancel_preview()
        },
    ]
}
