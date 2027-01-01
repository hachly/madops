// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::context::{BusinessEventInput, Ctx};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::kit::{NewPublicToken, add_public_token, remove_public_token};
use madops_base::record::state::{find_records, lock_records};
use madops_base::record::{Given, GiveTo, Holding, NotFree, Place, VisibleOptions, db_of, invalid, json_object, require_staff, not_found, rows, text, visible_record};
use serde_json::{Value, json};

use crate::availability::{FitOptions, Team, fits, handed_over, is_class, live, occurrences_read};
use crate::booking::{BOOKING_COLUMNS, BOOKING_KIND, BookingRow, Versioned, calendar_zone, keep_link, load_booking, log_booking, record_version, staff_names, take_under_contact, with_notices};
use crate::store::{Find, Obj, find_object, get_object, kinds, lock_keys, log_object, save_object};
use crate::time::{Clock, DAY, spoken_clock};
use crate::tools::bookings::{BOOKING_TOKEN, CLOSE_CHECKOUT, asked_now, guests_besides_booker, keep_change, link_opportunity, notify_of, owes, raise, refuse_double_booking, self_token, setting_of, strings_of, told_staff, unpaid, update_booking, visit_rows, whole_visit};
use crate::tools::common::{pass_on, self_service, str_of};
use crate::undo::{PutBack, live_of, notices_of, put_back_of};

pub async fn busy_among(ctx: &Ctx, db: &Db, place: &Place, cal: &Obj, row: &BookingRow, teams: Vec<Team>, except: &[String]) -> Result<Vec<String>, Error> {
    let now = ctx.now();
    let ahead: Vec<(i64, i64)> = occurrences_read(&row.occurrence_source(), None)?.into_iter().filter(|o| !o.cancelled && o.end > now).map(|o| (o.start, o.end)).collect();
    let (Some(from), Some(to)) = (ahead.iter().map(|(start, _)| *start).min(), ahead.iter().map(|(_, end)| *end).max()) else { return Ok(Vec::new()) };
    let mut busy = Vec::new();
    for team in teams {
        let mut data = cal.data.clone();
        data["assignment"] = json!({ "mode": "one", "userIds": team.user_ids });
        data["resources"] = if team.resource_ids.is_empty() { Value::Null } else { json!({ "pick": "all", "resourceIds": team.resource_ids }) };
        data["seats"] = json!(1);
        let mut setting = setting_of(ctx, db, place, &cal.id, &data, from, to, now, except).await?;
        setting.by_hand = true;
        setting.window = false;
        setting.classes.clear();
        setting.handed.clear();
        if ahead.iter().any(|(start, end)| !fits(&setting, &team, *start, *end, 1, FitOptions::default()).ok) {
            busy.extend(team.user_ids.into_iter().chain(team.resource_ids));
        }
    }
    Ok(busy)
}

pub async fn given_team(ctx: &Ctx, db: &Db, place: &Place, input: &Value, row: &BookingRow, in_visit: bool) -> Result<Option<Team>, Error> {
    let asked = |key: &str, had: &[String]| input.get(key).map_or_else(|| had.to_vec(), |ids| strings_of(Some(ids)));
    let team = Team { user_ids: asked("userIds", &row.user_ids), resource_ids: asked("resourceIds", &row.resource_ids) };
    if team.user_ids == row.user_ids && team.resource_ids == row.resource_ids {
        return Ok(None);
    }
    let path = if team.user_ids == row.user_ids { "resourceIds" } else { "userIds" };
    if self_service(ctx) {
        return Err(invalid(path, "Only the business gives an appointment to someone else.").into());
    }
    if in_visit || row.recurrence.is_some() {
        let what = if in_visit { "This appointment is part of a visit" } else { "This appointment repeats" };
        return Err(invalid(path, format!("{what}, so a move keeps who it is with.")).into());
    }
    for user in team.user_ids.iter().filter(|id| !row.user_ids.contains(id)) {
        require_staff(db, place, user, "userIds").await?;
    }
    for resource in team.resource_ids.iter().filter(|id| !row.resource_ids.contains(id)) {
        get_object(db, place, kinds::RESOURCE, resource, Find { lock: false, trash: false }).await?;
    }
    Ok(Some(team))
}

pub fn teams_given(cal: &Value, team: &Team, named: bool) -> Vec<Team> {
    let mut teams = vec![team.clone()];
    if !named && cal.pointer("/resources/pick").and_then(Value::as_str) == Some("one-of") {
        let others = strings_of(cal.pointer("/resources/resourceIds")).into_iter().filter(|id| !team.resource_ids.contains(id));
        teams.extend(others.map(|id| Team { user_ids: team.user_ids.clone(), resource_ids: vec![id] }));
    }
    teams
}

pub fn also_booking(cal: &Value, team: &Team) -> Value {
    let mut cal = cal.clone();
    let with = |had: Option<&Value>, more: &[String]| {
        let mut all = strings_of(had);
        all.extend(more.iter().filter(|id| !strings_of(had).contains(id)).cloned());
        all
    };
    let users = with(cal.pointer("/assignment/userIds"), &team.user_ids);
    let resources = with(cal.pointer("/resources/resourceIds"), &team.resource_ids);
    cal["assignment"]["userIds"] = json!(users);
    if !resources.is_empty() {
        cal["resources"]["resourceIds"] = json!(resources);
    }
    cal
}

pub async fn hand_over(ctx: &Ctx, db: &Db, place: &Place, cal: &Obj, before: &Versioned, team: &Team) -> Result<Versioned, Error> {
    let (row, now) = (&before.row, ctx.now());
    let next = BookingRow { user_ids: team.user_ids.clone(), resource_ids: team.resource_ids.clone(), ..row.clone() };
    let new: Vec<String> = next.user_ids.iter().filter(|id| !row.user_ids.contains(id)).cloned().collect();
    let told = told_handed(&cal.data, row, &next, &new, now)?;
    let saved = keep_change(ctx, db, place, before, next, told).await?;
    given_event(ctx, &cal.data, row, &saved.row).await?;
    Ok(saved)
}

pub fn alone(user_ids: &[String]) -> Vec<Team> {
    user_ids.iter().map(|id| Team { user_ids: vec![id.clone()], resource_ids: Vec::new() }).collect()
}

pub async fn give_to_contact(ctx: &Ctx, db: &Db, place: &Place, before: Versioned, to: &str) -> Result<Versioned, Error> {
    let now = ctx.now();
    match before.row.status.as_str() {
        "cancelled" => return Err(invalid("contactId", "This appointment is cancelled. Book a new one for them.").into()),
        "held" => return Err(invalid("contactId", "This appointment is held until it is paid. Once it is, it can go to someone else.").into()),
        _ => {}
    }
    if visible_record(ctx, place, to, VisibleOptions { lock: false, trash: false }).await?.kind != "contact" {
        return Err(not_found().into());
    }
    let together = match visit_rows(db, place, &before.row).await? {
        Some(visit) if visit.iter().any(|b| b.id == before.row.id) => visit,
        _ => vec![before.row.clone()],
    };
    if together.iter().any(unpaid) {
        let sale = json!({ "kind": BOOKING_TOKEN, "id": before.row.visit_id.as_deref().unwrap_or(&before.row.id) });
        ctx.tools().call(CLOSE_CHECKOUT, json!({ "reference": sale, "givenAway": true })).await?.into_result().map_err(pass_on)?;
    }
    let ids: Vec<String> = together.iter().map(|b| b.id.clone()).collect();
    let mut cals: HashMap<String, Obj> = HashMap::new();
    let mut puts: Vec<PutBack> = Vec::new();
    for was in together {
        cals.insert(was.calendar_id.clone(), get_object(db, place, kinds::CALENDAR, &was.calendar_id, Find { lock: false, trash: true }).await?);
        let ahead: Vec<_> = live_of(&was)?.into_iter().filter(|o| o.end > now).collect();
        refuse_double_booking(ctx, db, place, &was.calendar_id, (to, None), &ahead, &ids, "contactId", None).await?;
        let mut next = was.clone();
        next.contact_id = to.to_owned();
        if next.payment["restHoursBefore"].is_number() {
            next.payment["restByInvoice"] = json!(true);
        }
        if next.payment["checkout"].is_object() {
            next.payment["checkout"] = Value::Null;
        }
        if unpaid(&next) && next.payment["discount"].is_object() {
            if let Some(payment) = next.payment.as_object_mut() {
                payment.retain(|key, _| !["discount", "couponOff", "productsOff"].contains(&key.as_str()));
            }
            let mut everyone = whole_visit(db, place, &next.id).await?;
            if everyone.is_empty() {
                everyone.push(next.clone());
            }
            next.payment = asked_now(&next.payment, &everyone);
        }
        next.guests = Value::Array(guests_besides_booker(ctx, Some(to), None, was.guests.as_array().map_or(&[][..], Vec::as_slice)).await?);
        let mut put = put_back_of(next, was, now)?;
        put.given = true;
        puts.push(put);
    }
    let notices = notices_of(&puts, &cals, now);
    let mut out = None;
    let went: Vec<BookingRow> = puts.iter().map(|p| p.before.clone()).collect();
    for PutBack { row: mut next, before: was, .. } in puts {
        let was = Versioned { version: record_version(db, place, &was.id).await?, row: was };
        let told = notices.get(&next.id).cloned().unwrap_or_default();
        new_person(ctx, db, place, &mut next).await?;
        next.notices = Value::Array(with_notices(&next.notices, told, now));
        link_opportunity(ctx, db, place, &next.id, to, None, true).await?;
        let saved = update_booking(db, place, &next, now).await?;
        log_booking(ctx, Some(&was), &saved)?;
        if let Some(cal) = cals.get(&next.calendar_id) {
            person_event(ctx, &cal.data, &was.row, &saved.row).await?;
        }
        if next.id == before.row.id {
            out = Some(saved);
        }
    }
    if let Some(payer) = rest_follows(ctx, db, place, &went).await?.filter(|payer| payer.row.id == before.row.id) {
        out = Some(payer);
    }
    out.ok_or_else(|| Error::other("an appointment given to someone else is gone"))
}

pub async fn rest_follows(ctx: &Ctx, db: &Db, place: &Place, went: &[BookingRow]) -> Result<Option<Versioned>, Error> {
    let Some(first) = went.first() else { return Ok(None) };
    let payer_id = first.visit_id.as_ref().unwrap_or(&first.id);
    let mut now = whole_visit(db, place, payer_id).await?;
    if now.is_empty() {
        now.extend(load_booking(db, place, payer_id).await?);
    }
    let was: Vec<BookingRow> = now.iter().map(|r| went.iter().find(|w| w.id == r.id).unwrap_or(r).clone()).collect();
    let Some(at) = now.iter().position(|r| r.id == *payer_id) else { return Ok(None) };
    let payer = &now[at];
    if payer.payment["restInvoiceId"].is_null() || payer.payment["restFailedAt"].is_null() || owes(&was, &was[at]).contact_id == owes(&now, payer).contact_id {
        return Ok(None);
    }
    let version = lock_records(db, place, std::slice::from_ref(payer_id)).await?.get(payer_id).copied().unwrap_or(1);
    let mut next = payer.clone();
    next.payment["restFailedAt"] = Value::Null;
    let saved = update_booking(db, place, &next, ctx.now()).await?;
    log_booking(ctx, Some(&Versioned { row: payer.clone(), version }), &saved)?;
    Ok(Some(saved))
}

pub async fn new_person(ctx: &Ctx, db: &Db, place: &Place, row: &mut BookingRow) -> Result<(), Error> {
    if let Some(old) = row.public_token.take() {
        remove_public_token(db, BOOKING_TOKEN, &old).await?;
        let new = self_token(ctx, db).await?;
        add_public_token(db, &NewPublicToken { kind: BOOKING_TOKEN.to_owned(), value: Some(new.value.clone()), expires_at: new.expires_at, plain: false }).await?;
        db.execute("UPDATE bookings SET public_token = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(&row.id), text(&new.value)]).await?;
        keep_link(db, &row.id).await?;
        row.public_token = Some(new.value);
    }
    for n in row.notices.as_array_mut().into_iter().flatten().filter(|n| n["status"] == "queued" && n["kind"] != "follow-up") {
        n["status"] = json!("dropped");
    }
    Ok(())
}

pub async fn person_event(ctx: &Ctx, cal: &Value, row: &BookingRow, saved: &BookingRow) -> Result<(), Error> {
    let start = live_of(saved)?.iter().find(|o| o.end > ctx.now()).map_or(saved.start_at, |o| o.start);
    let mut data = json!({ "bookingId": row.id, "calendarId": row.calendar_id, "contactId": saved.contact_id, "previousContactId": row.contact_id, "start": iso_ms(start), "userIds": saved.user_ids, "previousUserIds": row.user_ids });
    if let Some(told) = told_staff(cal, &saved.user_ids).filter(|_| start > ctx.now()) {
        let title = format!("Appointment now for someone else: {}", str_of(cal, "name").unwrap_or(""));
        data["notify"] = notify_of(ctx, cal, &saved.time_zone, &told, title, |zone, clock| spoken_clock(start, zone, true, clock), &row.id).await?;
    }
    raise(ctx, "calendars.booking.handed-over", &row.id, data);
    Ok(())
}

pub fn told_handed(cal: &Value, was: &BookingRow, row: &BookingRow, users: &[String], now: i64) -> Result<Vec<Value>, Error> {
    if was.user_ids.is_empty() || users.is_empty() || matches!(row.status.as_str(), "held" | "cancelled") || cal["confirmations"].as_array().is_none_or(Vec::is_empty) {
        return Ok(Vec::new());
    }
    let next = occurrences_read(&row.occurrence_source(), None)?.into_iter().find(|o| !o.cancelled && o.start > now);
    Ok(next.map(|o| json!({ "kind": "handed", "items": [{ "date": o.original_date, "start": iso_ms(o.start), "previousStart": iso_ms(o.start) }] })).into_iter().collect())
}

pub async fn given_event(ctx: &Ctx, cal: &Value, row: &BookingRow, saved: &BookingRow) -> Result<(), Error> {
    let start = occurrences_read(&saved.occurrence_source(), None)?.into_iter().find(|o| !o.cancelled && o.end > ctx.now()).map_or(saved.start_at, |o| o.start);
    let added: Vec<String> = saved.user_ids.iter().filter(|id| !row.user_ids.contains(id)).cloned().collect();
    let mut data = json!({
        "bookingId": row.id,
        "calendarId": row.calendar_id,
        "contactId": row.contact_id,
        "start": iso_ms(start),
        "userIds": saved.user_ids,
        "previousUserIds": row.user_ids,
    });
    let told: Vec<String> = told_staff(cal, &added).unwrap_or_default().into_iter().filter(|id| added.contains(id)).collect();
    if !told.is_empty() {
        let title = format!("New appointment: {}", str_of(cal, "name").unwrap_or(""));
        data["notify"] = notify_of(ctx, cal, &saved.time_zone, &told, title, |zone, clock| spoken_clock(start, zone, true, clock), &row.id).await?;
    }
    raise(ctx, "calendars.booking.handed-over", &row.id, data);
    taken_from(ctx, cal, row, saved, start).await
}

pub async fn taken_from(ctx: &Ctx, cal: &Value, row: &BookingRow, saved: &BookingRow, start: i64) -> Result<(), Error> {
    let gone: Vec<String> = row.user_ids.iter().filter(|id| !saved.user_ids.contains(id)).cloned().collect();
    let told: Vec<String> = told_staff(cal, &gone).unwrap_or_default().into_iter().filter(|id| gone.contains(id)).collect();
    if told.is_empty() {
        return Ok(());
    }
    let title = format!("No longer yours: {}", str_of(cal, "name").unwrap_or(""));
    let with = staff_names(db_of(ctx)?, &saved.user_ids).await?;
    let words = |zone: &str, clock: Clock| {
        let when = spoken_clock(start, zone, true, clock);
        with.as_ref().map_or_else(|| when.clone(), |with| format!("{when}, now with {with}"))
    };
    let mut notify = notify_of(ctx, cal, &row.time_zone, &told, title, words, &row.id).await?;
    if let Some(map) = notify.as_object_mut() {
        map.shift_remove("recordId");
        map.shift_remove("module");
    }
    ctx.activity.event(BusinessEventInput::new("calendars.booking.taken-off", json_object(&json!({ "calendarId": row.calendar_id, "userIds": gone, "notify": notify }))));
    Ok(())
}

const AHEAD: &str = "coalesce(series_end_at, CASE WHEN recurrence IS NULL THEN end_at ELSE 'infinity'::timestamptz END) > now()";

pub async fn held(db: Db, account_id: String, user_ids: Vec<String>) -> Result<Vec<Holding>, Error> {
    let sql = format!(
        "SELECT u::text AS user_id, sub_account_id::text AS sub, count(*) AS n FROM bookings, unnest(user_ids) AS u
      WHERE account_id = $1 AND sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[]) AND user_ids && $2::uuid[] AND u = ANY ($2::uuid[]) AND {} AND {AHEAD}
      GROUP BY 1, 2",
        live()
    );
    let found = rows(&db, &sql, &[text(&account_id), Param::array(&user_ids)]).await?;
    Ok(found.iter().map(|r| Holding { user_id: r.string("user_id"), sub_account_id: r.string("sub"), kind: BOOKING_KIND.to_owned(), count: r.i64("n").unwrap_or(0) }).collect())
}

pub async fn give(ctx: Ctx, place: Place, to: GiveTo) -> Result<Given, Error> {
    let db = db_of(&ctx)?;
    let place = &place;
    let now = ctx.now();
    let sql = format!("SELECT {BOOKING_COLUMNS} FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND $3::uuid = ANY (user_ids) AND {} AND {AHEAD} ORDER BY start_at, id", live());
    let found: Vec<BookingRow> = rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(&to.from)]).await?.iter().map(BookingRow::from_row).collect();
    let mut given = Given::default();
    let mut cals: HashMap<String, Obj> = HashMap::new();
    let mut classes: HashMap<(String, i64), Option<String>> = HashMap::new();
    let mut turn = 0;
    for (at, one) in found.iter().enumerate() {
        take_under_contact(db, place, &one.id, true).await?;
        let Some(row) = load_booking(db, place, &one.id).await?.filter(|row| row.user_ids.contains(&to.from)) else { continue };
        if !cals.contains_key(&row.calendar_id) {
            cals.insert(row.calendar_id.clone(), get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?);
        }
        let Some(cal) = cals.get(&row.calendar_id) else { continue };
        lock_keys(db, &std::iter::once(row.calendar_id.clone()).chain(to.to.iter().cloned()).collect::<Vec<_>>()).await?;
        let class = is_class(&cal.data).then(|| (row.calendar_id.clone(), row.start_at));
        let mut busy = Vec::new();
        let new = match class.as_ref().and_then(|class| classes.get(class)) {
            Some(chosen) => chosen.clone(),
            None if to.to.is_empty() => None,
            None => {
                let together: Vec<String> = found[at..].iter().filter(|b| b.id == row.id || (class.is_some() && b.calendar_id == row.calendar_id && b.start_at == row.start_at)).map(|b| b.id.clone()).collect();
                let owner = find_records(db, place, std::slice::from_ref(&row.contact_id), false).await?.get(&row.contact_id).and_then(|c| c.owner_id.clone());
                let mut order: Vec<String> = (0..to.to.len()).map(|i| to.to[(turn + i) % to.to.len()].clone()).collect();
                order.sort_by_key(|id| Some(id) != owner.as_ref());
                turn += 1;
                busy = busy_among(&ctx, db, place, cal, &row, alone(&order), &together).await?;
                order.iter().find(|id| !busy.contains(id)).or(order.first()).cloned()
            }
        };
        if let Some(class) = class {
            classes.insert(class, new.clone());
        }
        let was = Versioned { version: record_version(db, place, &row.id).await?, row };
        let mut next = was.row.clone();
        next.user_ids.retain(|id| *id != to.from && Some(id) != new.as_ref());
        next.user_ids.splice(0..0, new.clone());
        let told = told_handed(&cal.data, &was.row, &next, &next.user_ids, now)?;
        let next = keep_change(&ctx, db, place, &was, next, told).await?.row;
        raise(&ctx, "calendars.booking.handed-over", &next.id, json!({ "bookingId": next.id, "calendarId": next.calendar_id, "contactId": next.contact_id, "start": iso_ms(next.start_at), "userIds": next.user_ids, "previousUserIds": was.row.user_ids }));
        given.add(new.as_deref(), BOOKING_KIND);
        if let Some(user_id) = new.filter(|id| busy.contains(id)) {
            let zone = calendar_zone(&cal.data, &next.time_zone);
            given.not_free.push(NotFree { record_id: next.id.clone(), user_id, name: str_of(&cal.data, "name").unwrap_or("").to_owned(), start: iso_ms(next.start_at), when: spoken_clock(next.start_at, &zone, true, Clock::H12) });
        }
    }
    hand_classes(&ctx, db, place, &to).await?;
    Ok(given)
}

async fn hand_classes(ctx: &Ctx, db: &Db, place: &Place, to: &GiveTo) -> Result<(), Error> {
    let mine: Vec<(String, i64)> = handed_over(db, place, ctx.now(), ctx.now() + 3660 * DAY).await?.into_iter().filter(|(_, users)| users.contains(&to.from)).map(|(class, _)| class).collect();
    for (calendar_id, start) in mine {
        let kept = rows(
            db,
            "SELECT id FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND data->>'calendarId' = $4 AND data->>'start' = $5 AND deleted_at IS NULL",
            &[text(&place.sub_account_id), text(&place.account_id), text(kinds::HANDOVER), text(&calendar_id), text(&iso_ms(start))],
        )
        .await?;
        for row in kept {
            let Some(before) = find_object(db, place, kinds::HANDOVER, &row.string("id"), Find { lock: true, trash: false }).await? else { continue };
            let mut data = before.data.clone();
            let mut users: Vec<String> = data["userIds"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|id| *id != to.from).map(str::to_owned).collect();
            if let Some(first) = to.to.first().filter(|id| !users.contains(id)) {
                users.insert(0, first.clone());
            }
            data["userIds"] = json!(users);
            let after = save_object(db, place, &before, &data).await?;
            log_object(ctx, Some(&before), &after);
        }
    }
    Ok(())
}
