// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, NestedCallOptions, kept};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode};
use madops_base::event_jobs::event_job_input;
use madops_base::ids::new_id;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::kit::bearer_text;
use madops_base::record::country::{phone_country, place_language, place_locale};
use madops_base::record::fields::hidden_keys;
use madops_base::record::kinds::standard_values;
use madops_base::record::state::{VisibleOptions, assignment_visibility, find_records, take_records, visible_record};
use madops_base::record::{Place, db_of, invalid, json_object, may_do, not_found, one, place_of, rows, text};
use madops_base::shared::words::{labelled, sms_said, words};
use madops_base::seams::engine::{EventAt, ScheduledEventInput, schedule_event};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{RoleAction, Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::availability::{FitOptions, Occurrence, fits, is_class, live, on_grid, only_who_is_here, teams_of};
use crate::booking::{BookingRow, LinkReach, email_html, reminder_run, zone_for_contact};
use crate::calendar::{durations_of, page_link};
use crate::defs;
use crate::schemas::{booked_contact, id, instant, person};
use crate::sight::hidden_calendars;
use crate::store::{Find, Obj, find_object, insert_object_until, kinds, lock_keys, log_object, new_slug};
use crate::time::{MINUTE, locale_in, spoken_for};
use crate::tools::bookings::{agent_visitor, bookable_calendar, booker_phone, refuse_double_booking, self_token, setting_of, take_booked, visitor_token};
use crate::tools::common::{booking_origin, find_link, is_visitor, pass_on, self_service, str_of};
use crate::tools::confirmations::{PURPOSE, send_asks, soonest_ways};
use crate::undo::live_of;

pub const LOOK: &str = "calendars.waitlist.look";
const JOINED: &str = "calendars.waitlist.joined";
const PLACE_OPENED: &str = "calendars.waitlist.place-opened";
const WAITLIST_DUE: &str = "calendars.waitlist.due";

enum Standing {
    Open,
    Full(i64),
    Off,
}

async fn standing(ctx: &Ctx, db: &Db, place: &Place, cal: &Obj, start: i64) -> Result<Standing, Error> {
    if !is_class(&cal.data) || cal.data.get("active") != Some(&Value::Bool(true)) || start <= ctx.now() {
        return Ok(Standing::Off);
    }
    let mut data = cal.data.clone();
    only_who_is_here(db, place, &mut data).await?;
    let usual = start + durations_of(&data).first().and_then(Value::as_i64).unwrap_or(60) * MINUTE;
    let mut setting = setting_of(ctx, db, place, &cal.id, &data, start, usual, ctx.now(), &[]).await?;
    setting.window = true;
    let end = setting.classes.keys().filter(|(at, _)| *at == start).map(|(_, end)| *end).min().unwrap_or(usual);
    let mut out = Standing::Off;
    for team in teams_of(&data, None, None).iter().filter(|team| on_grid(&setting, team, start)) {
        let fit = fits(&setting, team, start, end, 1, FitOptions::default());
        if fit.ok {
            return Ok(Standing::Open);
        }
        if fit.why == Some("full") {
            out = Standing::Full(end);
        }
    }
    Ok(out)
}

struct Waiting {
    id: String,
    calendar_id: String,
    contact_id: String,
    start: i64,
    end: i64,
    link_id: String,
    place_open: bool,
    told_at: Option<String>,
    joined_at: String,
    number: i64,
}

impl Waiting {
    fn from_row(row: &Row) -> Self {
        Waiting {
            id: row.string("id"),
            calendar_id: row.string("calendar_id"),
            contact_id: row.string("contact_id"),
            start: row.ms("start_at").unwrap_or(0),
            end: row.ms("end_at").unwrap_or(0),
            link_id: row.string("link_id"),
            place_open: row.bool("place_open") == Some(true),
            told_at: row.str("told_at"),
            joined_at: row.string("joined_at"),
            number: row.i64("number").unwrap_or(0),
        }
    }
}

async fn waiting(db: &Db, place: &Place, now: i64, calendar_id: Option<&str>, start: Option<i64>, contact_id: Option<&str>) -> Result<Vec<Waiting>, Error> {
    let found = rows(
        db,
        "SELECT * FROM (
           SELECT w.id, w.calendar_id, w.contact_id, w.start_at, w.end_at, w.link_id, w.place_open, w.told_at, w.joined_at,
                  row_number() OVER (PARTITION BY w.calendar_id, w.start_at ORDER BY w.joined_at, w.id)::int AS number
             FROM calendar_waitlist w
             JOIN records r ON r.sub_account_id = w.sub_account_id AND r.account_id = w.account_id AND r.kind = 'contact' AND r.id = w.contact_id AND r.deleted_at IS NULL
            WHERE w.sub_account_id = $1 AND w.account_id = $2 AND w.state = 'waiting' AND w.start_at > $3::timestamptz
              AND NOT EXISTS (SELECT 1 FROM calendar_objects b WHERE b.sub_account_id = w.sub_account_id AND b.account_id = w.account_id AND b.kind = $7 AND b.deleted_at IS NULL
                               AND b.data->>'calendarId' = w.calendar_id::text AND (b.data->>'start')::timestamptz <= w.start_at AND (b.data->>'end')::timestamptz > w.start_at)
              AND ($4::uuid IS NULL OR w.calendar_id = $4::uuid) AND ($5::timestamptz IS NULL OR w.start_at = $5::timestamptz)) everyone
         WHERE $6::uuid IS NULL OR contact_id = $6::uuid
         ORDER BY start_at, number LIMIT 1000",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&iso_ms(now)),
            Param::from(calendar_id.map(str::to_owned)),
            Param::from(start.map(iso_ms)),
            Param::from(contact_id.map(str::to_owned)),
            text(kinds::BLOCK),
        ],
    )
    .await?;
    Ok(found.iter().map(Waiting::from_row).collect())
}

async fn plan_look(db: &Db, calendar_id: &str, when: &str, at: i64, now: Option<i64>) -> Result<(), Error> {
    let input = ScheduledEventInput {
        record_kind: Some(kinds::CALENDAR.into()),
        record_id: Some(calendar_id.to_owned()),
        data: Some(Map::new()),
        now,
        ..ScheduledEventInput::new(format!("calendar-waitlist:{when}:{calendar_id}"), LOOK, EventAt::Ms(at))
    };
    schedule_event(db, &input).await
}

pub async fn look_again(db: &Db, calendar_id: &str, now: i64) -> Result<(), Error> {
    let found = rows(db, "SELECT 1 AS one FROM calendar_waitlist WHERE calendar_id = $1 AND state = 'waiting' AND start_at > $2::timestamptz LIMIT 1", &[text(calendar_id), text(&iso_ms(now))]).await?;
    if found.is_empty() { Ok(()) } else { plan_look(db, calendar_id, "now", now, Some(now)).await }
}

pub async fn follow_booking(db: &Db, row: &BookingRow, now: i64) -> Result<(), Error> {
    if !matches!(row.status.as_str(), "cancelled" | "held") {
        let starts: Vec<String> = live_of(row)?.iter().map(|o| iso_ms(o.start)).collect();
        db.execute(
            "UPDATE calendar_waitlist SET state = 'booked', booking_id = $1 WHERE calendar_id = $2 AND contact_id = $3 AND start_at = ANY ($4::timestamptz[]) AND state = 'waiting'",
            &[text(&row.id), text(&row.calendar_id), text(&row.contact_id), Param::array(&starts)],
        )
        .await?;
    }
    look_again(db, &row.calendar_id, now).await
}

fn out(cal_id: &str, contact_id: Option<&str>, start: i64, end: i64, number: Option<i64>, link: Option<&str>) -> Value {
    json!({ "calendarId": cal_id, "contactId": contact_id, "start": iso_ms(start), "end": iso_ms(end), "number": number, "link": link.map(page_link) })
}

async fn link_of(db: &Db, place: &Place, link_id: &str) -> Result<Option<(String, bool)>, Error> {
    let link = find_object(db, place, kinds::LINK, link_id, Find { lock: false, trash: true }).await?;
    Ok(link.and_then(|link| Some((link.slug?, link.data["typed"] == true))))
}

async fn who_joins(ctx: &Ctx, db: &Db, place: &Place, cal: &Obj, input: &Value) -> Result<String, Error> {
    if let Some(given) = str_of(input, "contactId").filter(|_| !is_visitor(ctx)) {
        take_booked(db, place, given, None).await?;
        let record = visible_record(ctx, place, given, VisibleOptions { lock: false, trash: false }).await?;
        if record.kind != "contact" {
            return Err(not_found().into());
        }
        if ctx.tenant.principal.kind == PrincipalKind::LiveAiAgent {
            let ids = [record.id.clone()];
            let reach = standard_values(db, place, "contact", &ids, &["email".to_owned(), "phone".to_owned()], false).await?;
            if !["email", "phone"].iter().any(|key| reach.get(&record.id).and_then(|v| v.get(*key)).and_then(Value::as_str).is_some_and(|v| !v.is_empty())) {
                return Err(invalid("contactId", "Ask for their email or phone number first, so they can be told when a place opens.").into());
            }
        }
        return Ok(record.id);
    }
    let Some(person) = input.get("person") else { return Err(invalid("contactId", "Name the Contact who waits, or the person.").into()) };
    let mut ask = Map::new();
    for key in ["firstName", "lastName", "email"] {
        if let Some(value) = person.get(key) {
            ask.insert(key.into(), value.clone());
        }
    }
    if let Some(phone) = str_of(person, "phone") {
        ask.insert("phone".into(), json!(booker_phone(phone, Some(&phone_country(db, place).await?), "person.phone")?));
    }
    if !["email", "phone"].iter().any(|key| ask.get(*key).and_then(Value::as_str).is_some_and(|v| !v.trim().is_empty())) {
        return Err(invalid("person.email", "Add an email or a phone number.").into());
    }
    if is_visitor(ctx) {
        ask.insert("source".into(), json!(format!("Booking page: {}", cal.str("name").unwrap_or("")).chars().take(200).collect::<String>()));
    }
    ask.insert("fillBlankName".into(), json!(true));
    let made = ctx.tools().call("contacts.upsert", Value::Object(ask)).await?.into_result().map_err(pass_on)?;
    let contact_id = made["contact"]["id"].as_str().unwrap_or("").to_owned();
    take_booked(db, place, &contact_id, None).await?;
    let record = find_records(db, place, std::slice::from_ref(&contact_id), false).await?.get(&contact_id).cloned();
    if record.is_none_or(|r| r.kind != "contact" || r.deleted_at.is_some()) { Err(not_found().into()) } else { Ok(contact_id) }
}

pub const WAITING: &str = "class-waiting";

fn log(ctx: &Ctx, w: (&str, &str, &str, i64), before: Option<&str>, after: &str) {
    let (id, calendar_id, contact_id, start) = w;
    let state = |state: &str| json_object(&json!({ "calendarId": calendar_id, "contactId": contact_id, "start": iso_ms(start), "state": state }));
    ctx.activity.change(ChangeLine::new(WAITING, id, before.map(&state), Some(state(after)), before.map(|_| 1), if before.is_some() { 2 } else { 1 }));
}

async fn join(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = ctx.now();
    let cal = bookable_calendar(&ctx, db, &place, str_of(&input, "calendarId").unwrap_or(""), false, false).await?;
    if !is_class(&cal.data) {
        return Err(invalid("calendarId", "This Calendar takes one person at a time, so it has no waiting list.").into());
    }
    let start = str_of(&input, "start").and_then(date_parse).unwrap_or(0);
    let contact_id = who_joins(&ctx, db, &place, &cal, &input).await?;
    lock_keys(db, std::slice::from_ref(&cal.id)).await?;
    let shown = Some(contact_id.as_str()).filter(|_| !is_visitor(&ctx));
    let class = standing(&ctx, db, &place, &cal, start).await?;
    let tells = input["unproven"] != true || matches!(class, Standing::Full(_));
    if let Some(w) = waiting(db, &place, now, Some(&cal.id), Some(start), Some(&contact_id)).await?.first().filter(|_| tells) {
        let link = if is_visitor(&ctx) { None } else { link_of(db, &place, &w.link_id).await? };
        return Ok(kept(&ctx, out(&cal.id, shown, start, w.end, Some(w.number), link.as_ref().map(|(link, _)| link.as_str()))));
    }
    let end = match class {
        Standing::Full(end) => end,
        Standing::Open => return Err(invalid("start", "A place is free in this class: book it instead.").into()),
        Standing::Off => return Err(invalid("start", "No class is open for booking then.").into()),
    };
    if !is_visitor(&ctx) && input["unproven"] != true {
        refuse_double_booking(&ctx, db, &place, &cal.id, (&contact_id, None), &[Occurrence { original_date: None, state: "booked", start, end }], &[], "contactId", None).await?;
    }
    let waitlist_id = new_id();
    let data = json!({ "calendarId": cal.id, "contactId": contact_id, "expiresAt": iso_ms(start), "usedAt": null, "waitlistId": waitlist_id, "typed": is_visitor(&ctx) });
    let until = self_token(&ctx, db).await?.expires_at;
    let link = insert_object_until(db, &place, kinds::LINK, &new_id(), &data, Some(&new_slug(kinds::LINK)), until).await?;
    log_object(&ctx, None, &link);
    db.execute(
        "INSERT INTO calendar_waitlist (sub_account_id, account_id, id, calendar_id, contact_id, start_at, end_at, link_id, joined_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        &[text(&place.sub_account_id), text(&place.account_id), text(&waitlist_id), text(&cal.id), text(&contact_id), text(&iso_ms(start)), text(&iso_ms(end)), text(&link.id), text(&iso_ms(now))],
    )
    .await?;
    db.query("SELECT calendars_waiting_link_lasts($1::uuid)", &[text(&waitlist_id)]).await?;
    log(&ctx, (&waitlist_id, &cal.id, &contact_id, start), None, "waiting");
    plan_look(db, &cal.id, "now", now, Some(now)).await?;
    let told = ScheduledEventInput { record_kind: Some(WAITING.into()), record_id: Some(waitlist_id.clone()), data: Some(Map::new()), now: Some(now), ..ScheduledEventInput::new(format!("calendar-waitlist-joined:{waitlist_id}"), JOINED, EventAt::Ms(now)) };
    schedule_event(db, &told).await?;
    let number = waiting(db, &place, now, Some(&cal.id), Some(start), Some(&contact_id)).await?.first().map(|w| w.number);
    let mut answer = out(&cal.id, shown, start, end, number, link.slug.as_deref());
    if shown.is_some() {
        answer["id"] = json!(waitlist_id);
    }
    Ok(answer)
}

pub async fn of_link(db: &Db, place: &Place, link: &Obj) -> Result<Option<(String, Row)>, Error> {
    let Some(waitlist_id) = link.str("waitlistId") else { return Ok(None) };
    let found = one(db, "SELECT contact_id, calendar_id, start_at, end_at, state, told_at FROM calendar_waitlist WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(waitlist_id)]).await?;
    Ok(found.map(|row| (row.string("contact_id"), row)))
}

async fn leave(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (calendar_id, contact_id, start) = match str_of(&input, "linkToken") {
        Some(token) => {
            let Some(link) = find_link(db, &place, token).await? else { return Err(not_found().into()) };
            let Some((contact_id, row)) = of_link(db, &place, &link).await? else { return Err(not_found().into()) };
            (row.string("calendar_id"), contact_id, row.ms("start_at").unwrap_or(0))
        }
        None => {
            let (Some(calendar_id), Some(start), Some(contact_id)) = (str_of(&input, "calendarId"), str_of(&input, "start").and_then(date_parse), str_of(&input, "contactId").filter(|_| !is_visitor(&ctx))) else {
                return Err(invalid("contactId", "Name the class (calendarId and start) and the Contact who leaves its waiting list.").into());
            };
            if hidden_calendars(&ctx, db, &place).await?.iter().any(|id| id == calendar_id) {
                return Err(not_found().into());
            }
            (calendar_id.to_owned(), visible_record(&ctx, &place, contact_id, VisibleOptions { lock: false, trash: false }).await?.id, start)
        }
    };
    take_booked(db, &place, &contact_id, None).await?;
    let left = rows(
        db,
        "UPDATE calendar_waitlist SET state = 'left' WHERE sub_account_id = $1 AND account_id = $2 AND calendar_id = $3 AND contact_id = $4 AND start_at = $5::timestamptz AND state = 'waiting'
           AND ($6::text[] IS NULL OR id::text = ANY($6::text[])) RETURNING id, end_at",
        &[text(&place.sub_account_id), text(&place.account_id), text(&calendar_id), text(&contact_id), text(&iso_ms(start)), input["among"].clone().into()],
    )
    .await?;
    let answer = json!({ "left": !left.is_empty() });
    for row in &left {
        log(&ctx, (&row.string("id"), &calendar_id, &contact_id, start), Some("waiting"), "left");
    }
    Ok(if left.is_empty() { kept(&ctx, answer) } else { answer })
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = str_of(&input, "contactId");
    if self_service(&ctx) && contact_id.is_none() {
        return Err(not_found().into());
    }
    let mut found = waiting(db, &place, ctx.now(), str_of(&input, "calendarId"), str_of(&input, "start").and_then(date_parse), contact_id).await?;
    let hidden = hidden_calendars(&ctx, db, &place).await?;
    found.retain(|w| !hidden.contains(&w.calendar_id));
    let ids: Vec<String> = found.iter().map(|w| w.contact_id.clone()).collect();
    let seen = if self_service(&ctx) {
        ids.iter().map(|id| (id.clone(), true)).collect()
    } else if may_do(&ctx, &place, "contacts", RoleAction::View).await? {
        assignment_visibility(&ctx, db, &place, &ids).await?
    } else {
        Default::default()
    };
    let hidden = hidden_keys(&[], &ctx.visibility);
    let fields: Vec<String> = ["firstName", "lastName", "email", "phone"].into_iter().filter(|key| !hidden.contains(*key)).map(str::to_owned).collect();
    let values = standard_values(db, &place, "contact", &ids, &fields, false).await?;
    let mut names: BTreeMap<String, Option<String>> = BTreeMap::new();
    for w in &found {
        if !names.contains_key(&w.calendar_id) {
            let cal = find_object(db, &place, kinds::CALENDAR, &w.calendar_id, Find::default()).await?;
            names.insert(w.calendar_id.clone(), cal.and_then(|cal| cal.str("name").map(str::to_owned)));
        }
    }
    let shown = found.iter().filter(|w| seen.get(&w.contact_id) == Some(&true)).filter_map(|w| {
        let name = names.get(&w.calendar_id)?.as_deref()?;
        Some(json!({
            "calendarId": w.calendar_id,
            "name": name,
            "start": iso_ms(w.start),
            "end": iso_ms(w.end),
            "contactId": w.contact_id,
            "contact": values.get(&w.contact_id),
            "number": w.number,
            "placeOpen": w.place_open,
            "toldAt": w.told_at,
            "joinedAt": w.joined_at,
        }))
    });
    Ok(json!({ "waiting": shown.collect::<Vec<_>>() }))
}

async fn held_for(db: &Db, place: &Place, link: &Obj, calendar_id: &str, contact_id: &str, start: i64) -> Result<Value, Error> {
    let sql = format!("SELECT hold_expires_at, payment->'checkout'->>'url' AS pay_url FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND calendar_id = $3 AND contact_id = $4 AND start_at = $5::timestamptz AND ($6::uuid IS NULL OR link_id = $6::uuid) AND status = 'held' AND {} LIMIT 1", live());
    let held = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(calendar_id), text(contact_id), text(&iso_ms(start)), Param::from((link.data["typed"] == true).then(|| link.id.clone()))]).await?;
    Ok(held.map_or(Value::Null, |row| json!({ "until": row.ms("hold_expires_at").map(iso_ms), "payUrl": row.str("pay_url") })))
}

pub async fn page_of(ctx: &Ctx, db: &Db, place: &Place, cal: &Obj, link: &Obj) -> Result<Option<Result<Value, &'static str>>, Error> {
    let Some((contact_id, row)) = of_link(db, place, link).await? else { return Ok(None) };
    let start = row.ms("start_at").unwrap_or(0);
    if start <= ctx.now() {
        return Ok(Some(Err("This class has started.")));
    }
    match row.string("state").as_str() {
        "left" => return Ok(Some(Err("You left the waiting list."))),
        "booked" => return Ok(Some(Err("Your place in this class was booked."))),
        _ => {}
    }
    let open = match standing(ctx, db, place, cal, start).await? {
        Standing::Open => true,
        Standing::Full(_) => false,
        Standing::Off => return Ok(Some(Err("This class is no longer open for booking."))),
    };
    let number = waiting(db, place, ctx.now(), Some(&cal.id), Some(start), Some(&contact_id)).await?.first().map(|w| w.number);
    let held = held_for(db, place, link, &cal.id, &contact_id, start).await?;
    Ok(Some(Ok(json!({ "start": iso_ms(start), "end": iso_ms(row.ms("end_at").unwrap_or(start)), "number": number, "open": open && held.is_null(), "told": row.str("told_at").is_some(), "held": held }))))
}

async fn tell_one(ctx: &Ctx, language: &str, origin: Option<&str>, cal: &Value, w: &Waiting, (link, typed): &(String, bool), when: &str) -> Result<bool, Error> {
    let name = str_of(cal, "name").unwrap_or("");
    let url = format!("{}{}", origin.unwrap_or(""), page_link(link));
    let with_link = words(language, "server.booking.placeOpened", &[("name", name), ("when", when), ("link", &url)]);
    let without = words(language, "server.booking.placeOpenedSubject", &[("name", &format!("{name}, {when}"))]);
    let reach = LinkReach::of_waiting(db_of(ctx)?, &place_of(&ctx.tenant)?, &w.contact_id, *typed).await?;
    let mut ways = soonest_ways(cal.get("confirmations"));
    ways.sort_by_key(|c| !reach.sure_on(str_of(c, "channel").unwrap_or("")));
    let mut asks: Vec<(String, Value)> = Vec::new();
    for (i, c) in ways.iter().enumerate() {
        let (to, linked) = reach.on(str_of(c, "channel").unwrap_or(""));
        let body = if linked { &with_link } else { &without };
        let said = if str_of(c, "channel") == Some("sms") { sms_said(body) } else { body.clone() };
        let mut ask = json!({ "contactId": w.contact_id, "channel": c["channel"], "body": said, "purpose": PURPOSE, "system": { "lang": language }, "stillDue": { "tool": WAITLIST_DUE, "input": { "id": w.id } } });
        if let Some(to) = to {
            ask["to"] = json!(to);
        }
        for key in ["channelAccountId", "from"] {
            if let Some(value) = str_of(c, key).filter(|v| !v.is_empty() && (key != "from" || str_of(c, "channel") == Some("email"))) {
                ask[key] = json!(value);
            }
        }
        if str_of(c, "channel") == Some("email") {
            ask["subject"] = json!(words(language, "server.booking.placeOpenedSubject", &[("name", name)]));
            ask["html"] = json!(email_html(body, Some(&url)));
            ask["system"] = json!({ "lang": language });
            if linked {
                ask["system"]["action"] = json!({ "label": words(language, "server.booking.placeOpenedAction", &[]), "url": url });
            }
        }
        asks.push((format!("{}-{}-{i}", w.id, w.told_at.as_deref().unwrap_or("first")), ask));
    }
    Ok(send_asks(ctx, asks, true).await?.sent > 0)
}

async fn confirm(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| Ok(kept(&ctx, json!({ "sent": false, "skipped": skipped })));
    let row = one(
        db,
        "SELECT w.id, w.calendar_id, w.contact_id, w.start_at, w.link_id FROM calendar_waitlist w
           JOIN records r ON r.sub_account_id = w.sub_account_id AND r.account_id = w.account_id AND r.kind = 'contact' AND r.id = w.contact_id AND r.deleted_at IS NULL
          WHERE w.sub_account_id = $1 AND w.account_id = $2 AND w.id = $3::uuid AND w.state = 'waiting' AND w.start_at > $4::timestamptz",
        &[text(&place.sub_account_id), text(&place.account_id), Param::from(str_of(&input, "recordId").map(str::to_owned)), text(&iso_ms(ctx.now()))],
    )
    .await?;
    let Some(row) = row else { return nothing("They no longer wait for the class.") };
    let (waitlist_id, contact_id, start) = (row.string("id"), row.string("contact_id"), row.ms("start_at").unwrap_or(0));
    let Some(cal) = find_object(db, &place, kinds::CALENDAR, &row.string("calendar_id"), Find::default()).await? else { return nothing("The Calendar is gone.") };
    let by = cal.data.get("confirmations").and_then(Value::as_array).into_iter().flatten().find(|c| str_of(c, "channel") == Some("email"));
    let Some(by) = by else { return nothing("The Calendar confirms nothing by email.") };
    let (Some((link, typed)), Some(origin)) = (link_of(db, &place, &row.string("link_id")).await?, booking_origin(&ctx).await?) else { return nothing("Their page has no address.") };
    let reach = LinkReach::of_waiting(db, &place, &contact_id, typed).await?;
    let (to, linked) = reach.on("email");
    let language = place_language(db, &place).await?;
    let locale = locale_in(language, place_locale(db, &place).await?.as_deref());
    let zone = zone_for_contact(db, &place, &Value::Null, cal.str("timeZone").unwrap_or("UTC"), &contact_id, &cal.data, ctx.now()).await?;
    let (name, url) = (cal.str("name").unwrap_or(""), format!("{origin}{}", page_link(&link)));
    let said = words(language, "server.booking.waiting", &[("name", name), ("when", &spoken_for(start, &zone, true, locale.as_deref(), None))]);
    let leave = words(language, "server.booking.waitingAction", &[]);
    let mut ask = json!({
        "contactId": contact_id,
        "channel": "email",
        "subject": words(language, "server.booking.waitingSubject", &[("name", name)]),
        "body": said,
        "html": email_html(&said, None),
        "system": { "lang": language },
        "purpose": PURPOSE,
        "stillDue": { "tool": WAITLIST_DUE, "input": { "id": waitlist_id, "joined": true } },
    });
    if linked {
        ask["body"] = json!(format!("{said}\n{}", labelled(language, &leave, &url)));
        ask["system"]["action"] = json!({ "label": leave, "url": url });
    }
    if let Some(to) = to {
        ask["to"] = json!(to);
    }
    for key in ["channelAccountId", "from"] {
        if let Some(value) = str_of(by, key).filter(|v| !v.is_empty()) {
            ask[key] = json!(value);
        }
    }
    match ctx.tools().call_with("conversations.send", ask, NestedCallOptions { key: Some(format!("waiting-{waitlist_id}")), ..Default::default() }).await?.into_result() {
        Ok(_) => Ok(json!({ "sent": true, "skipped": null })),
        Err(error) if error.code == ErrorCode::OperationInProgress => Err(pass_on(error)),
        Err(error) => nothing(&error.message),
    }
}

async fn tell(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = ctx.now();
    let calendar_id = str_of(&input, "recordId").unwrap_or("").to_owned();
    let answer = |told: usize| json!({ "calendarId": calendar_id, "told": told });
    lock_keys(db, &[format!("waitlist:{calendar_id}")]).await?;
    let cal = if calendar_id.is_empty() { None } else { find_object(db, &place, kinds::CALENDAR, &calendar_id, Find::default()).await? };
    let Some(cal) = cal else { return Ok(kept(&ctx, json!({ "calendarId": null, "told": 0 }))) };
    let mut classes: BTreeMap<i64, Vec<Waiting>> = BTreeMap::new();
    for w in waiting(db, &place, now, Some(&cal.id), None, None).await? {
        classes.entry(w.start).or_default().push(w);
    }
    let booked = rows(
        db,
        "SELECT w.id FROM calendar_waitlist w JOIN bookings b ON b.sub_account_id = w.sub_account_id AND b.account_id = w.account_id AND b.calendar_id = w.calendar_id AND b.contact_id = w.contact_id AND b.start_at = w.start_at
          WHERE w.sub_account_id = $1 AND w.account_id = $2 AND w.calendar_id = $3 AND w.state = 'waiting' AND b.status <> 'cancelled' AND (b.status <> 'held' OR b.hold_expires_at > now())",
        &[text(&place.sub_account_id), text(&place.account_id), text(&cal.id)],
    )
    .await?;
    let booked: HashSet<String> = booked.iter().map(|r| r.string("id")).collect();
    let mut later: Option<i64> = None;
    let mut fresh: Vec<(Waiting, String)> = Vec::new();
    for (start, people) in classes.iter_mut() {
        if !matches!(standing(&ctx, db, &place, &cal, *start).await?, Standing::Open) {
            db.execute(
                "UPDATE calendar_waitlist SET place_open = false WHERE sub_account_id = $1 AND account_id = $2 AND calendar_id = $3 AND start_at = $4::timestamptz AND state = 'waiting' AND place_open",
                &[text(&place.sub_account_id), text(&place.account_id), text(&cal.id), text(&iso_ms(*start))],
            )
            .await?;
            continue;
        }
        let mut seen: HashSet<String> = HashSet::new();
        for w in std::mem::take(people) {
            if w.place_open || booked.contains(&w.id) || !seen.insert(w.contact_id.clone()) {
                continue;
            }
            let zone = zone_for_contact(db, &place, &Value::Null, cal.str("timeZone").unwrap_or("UTC"), &w.contact_id, &cal.data, now).await?;
            match reminder_run(cal.data.get("reminderWindow").unwrap_or(&Value::Null), &zone, now, w.start).runs {
                Some(at) if at > now => later = Some(later.map_or(at, |l| l.min(at))),
                _ => fresh.push((w, zone)),
            }
        }
    }
    let contact_ids: Vec<String> = fresh.iter().map(|(w, _)| w.contact_id.clone()).collect();
    take_records(db, &place, &contact_ids, &[]).await?;
    let taken = rows(
        db,
        "UPDATE calendar_waitlist SET place_open = true WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY ($3::uuid[]) AND state = 'waiting' AND NOT place_open RETURNING id",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&fresh.iter().map(|(w, _)| w.id.clone()).collect::<Vec<_>>())],
    )
    .await?;
    let taken: HashSet<String> = taken.iter().map(|r| r.string("id")).collect();
    let origin = booking_origin(&ctx).await?;
    let language = place_language(db, &place).await?;
    let locale = locale_in(language, place_locale(db, &place).await?.as_deref());
    let mut told = 0;
    for (w, zone) in fresh.iter().filter(|(w, _)| taken.contains(&w.id)) {
        let Some(link) = link_of(db, &place, &w.link_id).await? else { continue };
        let went = tell_one(&ctx, language, origin.as_deref(), &cal.data, w, &link, &spoken_for(w.start, zone, false, locale.as_deref(), None)).await?;
        if went {
            db.execute("UPDATE calendar_waitlist SET told_at = $4::timestamptz WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(&w.id), text(&iso_ms(now))]).await?;
        }
        let mut event = BusinessEventInput::new(PLACE_OPENED, json_object(&json!({ "calendarId": cal.id, "contactId": w.contact_id, "start": iso_ms(w.start), "end": iso_ms(w.end) })));
        event.record_kind = Some("contact".into());
        event.record_id = Some(w.contact_id.clone());
        ctx.activity.event(event);
        told += usize::from(went);
    }
    if let Some(at) = later {
        plan_look(db, &cal.id, "window", at, Some(now)).await?;
    }
    let holds = rows(
        db,
        "SELECT min(b.hold_expires_at) AS at FROM bookings b WHERE b.sub_account_id = $1 AND b.account_id = $2 AND b.calendar_id = $3 AND b.status = 'held' AND b.hold_expires_at > now() AND b.start_at = ANY ($4::timestamptz[])",
        &[text(&place.sub_account_id), text(&place.account_id), text(&cal.id), Param::array(&classes.keys().map(|at| iso_ms(*at)).collect::<Vec<_>>())],
    )
    .await?;
    if let Some(at) = holds.first().and_then(|r| r.ms("at")) {
        plan_look(db, &cal.id, "hold", at + 1_000, None).await?;
    }
    Ok(if taken.is_empty() { kept(&ctx, answer(0)) } else { answer(told) })
}

async fn due(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = one(db, "SELECT calendar_id, start_at, state FROM calendar_waitlist WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(str_of(&input, "id").unwrap_or(""))]).await?;
    let reason = match found {
        Some(row) if row.string("state") == "waiting" && input["joined"] == true => (row.ms("start_at").unwrap_or(0) <= ctx.now()).then_some("the class has started"),
        Some(row) if row.string("state") == "waiting" => match find_object(db, &place, kinds::CALENDAR, &row.string("calendar_id"), Find::default()).await? {
            Some(cal) if matches!(standing(&ctx, db, &place, &cal, row.ms("start_at").unwrap_or(0)).await?, Standing::Open) => None,
            _ => Some("the place was taken or the class is off since it was written"),
        },
        _ => Some("they no longer wait for the class"),
    };
    Ok(json!({ "due": reason.is_none(), "reason": reason }))
}

fn joined() -> Schema {
    z::object([
        ("id", id().optional().describe("The place on the list this call made; left out when they were on it already, and for a visitor.")),
        ("calendarId", id()),
        ("contactId", id().nullable().describe("Who waits; null for a visitor.")),
        ("start", instant()),
        ("end", instant()),
        ("number", z::number().int().nullable().describe("Their place in the list: 1 joined first.")),
        ("link", z::string().nullable().describe("Their own page: how the class stands, a free place to book, and leaving the list. Null for a visitor who was on the list already.")),
    ])
}

pub fn tools() -> Vec<Tool> {
    let token: Arc<dyn Fn(&Value) -> Option<madops_base::tool::PublicToken> + Send + Sync> = Arc::new(visitor_token);
    vec![
        Tool {
            input: z::object([("calendarId", id()), ("start", instant()), ("contactId", id().optional()), ("person", person().optional()), ("unproven", z::platform_field(z::boolean()).optional().describe("Whoever joins may not be the Contact: nothing on file is told."))]),
            output: joined(),
            visitor: agent_visitor(vec!["contacts.upsert"], false, token.clone()),
            handler: handler(join),
            ..defs::calendars_waitlist_join()
        },
        Tool {
            input: z::object([("calendarId", id().optional()), ("start", instant().optional()), ("contactId", id().optional()), ("linkToken", bearer_text(z::string().min(1).max(200)).optional()), ("among", z::platform_field(z::array(id())).optional().describe("Only these places on the list: those the same chat made."))]),
            output: z::object([("left", z::boolean().describe("False when they were not on it."))]),
            visitor: agent_visitor(Vec::new(), true, token),
            handler: handler(leave),
            ..defs::calendars_waitlist_leave()
        },
        Tool {
            input: z::object([("calendarId", id().optional()), ("start", instant().optional()), ("contactId", id().optional())]),
            output: z::object([(
                "waiting",
                z::array(z::object([
                    ("calendarId", id()),
                    ("name", z::string()),
                    ("start", instant()),
                    ("end", instant()),
                    ("contactId", id()),
                    ("contact", booked_contact()),
                    ("number", z::number().int()),
                    ("placeOpen", z::boolean().describe("A place is open now and they were told of it, or could not be.")),
                    ("toldAt", instant().nullable().describe("When they were last told of a free place; null when never, or when no message could reach them.")),
                    ("joinedAt", instant()),
                ])),
            )]),
            handler: handler(list),
            ..defs::calendars_waitlist_list()
        },
        Tool { input: event_job_input(), output: z::object([("sent", z::boolean()), ("skipped", z::string().nullable())]), handler: handler(confirm), ..defs::calendars_waitlist_confirm() },
        Tool { input: event_job_input(), output: z::object([("calendarId", id().nullable()), ("told", z::number().int())]), handler: handler(tell), ..defs::calendars_waitlist_tell() },
        Tool {
            input: z::object([("id", id()), ("joined", z::boolean().optional().describe("Asked for the message that they are on the list, not for one of a free place."))]),
            output: z::object([("due", z::boolean()), ("reason", z::string().nullable())]),
            handler: handler(due),
            ..defs::calendars_waitlist_due()
        },
    ]
}
