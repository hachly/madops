// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ToolError};
use madops_base::ids::new_id;
use madops_base::json::iso_ms;
use madops_base::record::access::require_staff;
use madops_base::record::{Place, db_of, invalid, json_object, not_found, place_of, place_zone, rows, text};
use madops_base::tool::{Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::availability::{Range, SeriesSource, block_occurrences, busy_elsewhere, held_times, live};
use crate::booking::{BOOKING_COLUMNS, BookingRow, visible_only};
use crate::defs;
use madops_base::shared::wall_clock::{known_time_zone, time_zone};
use crate::schemas::{id, instant, local_date, local_time, recurrence};
use crate::sight::hidden_calendars;
use crate::store::{LOCK, Obj, get_object, insert_object, kinds, list_objects, lock_keys, log_object, same_value, save_object, save_object_at};
use crate::time::{DAY, MINUTE, Rule, add_days, days_between, local_of, resolve_local, rule_problem};
use crate::tools::calendars::live_calendar;
use crate::tools::common::{start_of, str_of};
use crate::tools::elsewhere::recheck_elsewhere;
use crate::tools::trash::tell_restored_clashes;
use crate::tools::waitlist::look_again;

pub const MAX_LIST_DAYS: i64 = 62;

fn owner_fields() -> Vec<(&'static str, Schema)> {
    vec![
        ("userId", id().optional().describe("A User's time: no Calendar books them then.")),
        ("calendarId", id().optional().describe("A Calendar's time: it takes no bookings then, whoever it books.")),
        ("resourceId", id().optional().describe("A Resource's time: no Calendar books it then.")),
    ]
}

fn block_recurrence() -> Schema {
    recurrence(time_zone()).extend([("count", z::number().int().positive().max(500.0).optional()), ("until", local_date().optional())])
}

fn local_at() -> Schema {
    z::object([("date", local_date()), ("time", local_time())])
}

fn block() -> Schema {
    z::object([
        ("id", id()),
        ("title", z::string()),
        ("userId", id().nullable()),
        ("calendarId", id().nullable()),
        ("resourceId", id().nullable()),
        ("start", instant()),
        ("end", instant()),
        ("timeZone", z::string()),
        (
            "recurrence",
            z::object([
                ("rule", z::string()),
                ("timeZone", z::string()),
                ("startsOn", local_date()),
                ("startsAt", z::string().optional()),
                ("count", z::number().int().optional()),
                ("until", local_date().optional()),
            ])
            .nullable(),
        ),
        ("deletedAt", instant().nullable()),
    ])
}

fn covers() -> Schema {
    z::object([
        ("bookings", z::array(z::object([("id", id()), ("calendarId", id()), ("contactId", id()), ("start", instant()), ("end", instant())]))),
        ("hidden", z::number().int()),
        ("elsewhere", z::number().int().describe("For a User's block: how many of its times the User is also booked or busy in another Sub-account, which keeps that time.")),
        ("warning", z::string().nullable()),
    ])
}

fn null_or(v: Option<&Value>) -> Value {
    v.cloned().unwrap_or(Value::Null)
}

pub fn own_time(ctx: &Ctx, block: &Value) -> bool {
    !ctx.visibility.only_assigned || str_of(block, "userId").is_some_and(|user| ctx.visibility.viewer_id.as_deref() == Some(user))
}

pub fn require_own_time(ctx: &Ctx, block: &Value) -> Result<(), Error> {
    if own_time(ctx, block) { Ok(()) } else { Err(ToolError::forbidden("Your Role covers your own time only, so you block off, change or free no one else's.").into()) }
}

pub fn block_seen(ctx: &Ctx, mut block: Value) -> Value {
    if str_of(&block, "userId").is_some() && !own_time(ctx, &block) {
        block["title"] = json!("Busy");
    }
    block
}

fn block_out(obj: &Obj) -> Value {
    let d = &obj.data;
    let recurrence = match d.get("recurrence") {
        Some(Value::Object(r)) => {
            let mut out = Map::new();
            out.insert("rule".into(), null_or(r.get("rule")));
            out.insert("timeZone".into(), null_or(r.get("timeZone")));
            out.insert("startsOn".into(), null_or(r.get("startsOn")));
            for key in ["startsAt", "count", "until"] {
                if let Some(v) = r.get(key) {
                    out.insert(key.into(), v.clone());
                }
            }
            Value::Object(out)
        }
        _ => Value::Null,
    };
    json!({
        "id": obj.id,
        "title": null_or(d.get("title")),
        "userId": null_or(d.get("userId")),
        "calendarId": null_or(d.get("calendarId")),
        "resourceId": null_or(d.get("resourceId")),
        "start": null_or(d.get("start")),
        "end": null_or(d.get("end")),
        "timeZone": null_or(d.get("timeZone")),
        "recurrence": recurrence,
        "deletedAt": obj.deleted_at,
    })
}

fn with_covers(mut out: Value, covers: Value) -> Value {
    if let Value::Object(map) = &mut out {
        map.insert("covers".into(), covers);
    }
    out
}

async fn require_seen(ctx: &Ctx, db: &Db, place: &Place, block: &Value) -> Result<(), Error> {
    if let Some(calendar_id) = str_of(block, "calendarId") {
        if hidden_calendars(ctx, db, place).await?.iter().any(|id| id == calendar_id) {
            return Err(not_found().into());
        }
    }
    Ok(())
}

async fn owner_of(db: &Db, place: &Place, input: &Value) -> Result<Map<String, Value>, Error> {
    let user_id = str_of(input, "userId");
    let calendar_id = str_of(input, "calendarId");
    let resource_id = str_of(input, "resourceId");
    if [user_id, calendar_id, resource_id].iter().filter(|v| v.is_some()).count() != 1 {
        return Err(invalid("userId", "Name whose time is blocked: one User, one Calendar or one Resource.").into());
    }
    if let Some(user_id) = user_id {
        require_staff(db, place, user_id, "userId").await?;
    }
    if let Some(calendar_id) = calendar_id {
        live_calendar(db, place, calendar_id, false).await?;
    }
    if let Some(resource_id) = resource_id {
        let found = rows(
            db,
            "SELECT 1 FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND id = $4 AND deleted_at IS NULL",
            &[text(&place.sub_account_id), text(&place.account_id), text(kinds::RESOURCE), text(resource_id)],
        )
        .await?;
        if found.is_empty() {
            return Err(invalid("resourceId", "No such Resource in this Sub-account.").into());
        }
    }
    let mut out = Map::new();
    out.insert("userId".into(), json!(user_id));
    out.insert("calendarId".into(), json!(calendar_id));
    out.insert("resourceId".into(), json!(resource_id));
    Ok(out)
}

fn owner_key(d: &Value) -> String {
    ["userId", "calendarId", "resourceId"].iter().find_map(|k| str_of(d, k)).unwrap_or("").to_owned()
}

fn ms(text: &str) -> Option<i64> {
    madops_base::js::date_parse(text)
}

fn times_of(input: &Value) -> Result<Map<String, Value>, Error> {
    let zone = str_of(input, "timeZone").unwrap_or("");
    let start = start_of(input, zone)?.at;
    let end_given = str_of(input, "end");
    let end = if let Some(end) = end_given {
        ms(end).unwrap_or(i64::MIN)
    } else if let Some(local) = input.get("endLocal").filter(|v| v.is_object()) {
        let date = str_of(local, "date").unwrap_or("");
        let time = str_of(local, "time").unwrap_or("");
        let resolved = resolve_local(date, time, zone, None);
        if !resolved.exists {
            return Err(invalid("endLocal.time", format!("{time} does not exist on {date} in {zone}: the clocks change then. Pick another time.")).into());
        }
        resolved.at
    } else {
        return Err(invalid("end", "Give the end, as an instant or as a local date and time.").into());
    };
    if end <= start {
        return Err(invalid(if end_given.is_some() { "end" } else { "endLocal" }, "The block ends before it starts.").into());
    }
    if end - start > 31 * DAY {
        return Err(invalid("end", "Block at most 31 days at a time; a longer absence is several blocks, or a series.").into());
    }
    let mut recurrence = Value::Null;
    if let Some(r) = input.get("recurrence").filter(|r| r.is_object()) {
        let rule = Rule {
            rule: str_of(r, "rule").unwrap_or("").to_owned(),
            time_zone: str_of(r, "timeZone").unwrap_or("").to_owned(),
            starts_on: str_of(r, "startsOn").unwrap_or("").to_owned(),
            starts_at: Some(str_of(r, "startsAt").unwrap_or("00:00").to_owned()),
            count: r.get("count").and_then(Value::as_f64),
            until: str_of(r, "until").map(str::to_owned),
        };
        if let Some(problem) = rule_problem(&rule) {
            return Err(invalid("recurrence.rule", problem).into());
        }
        let mut made = Map::new();
        made.insert("rule".into(), null_or(r.get("rule")));
        made.insert("timeZone".into(), null_or(r.get("timeZone")));
        made.insert("startsOn".into(), null_or(r.get("startsOn")));
        let starts_at = match str_of(r, "startsAt") {
            Some(at) => at.to_owned(),
            None => local_of(start, str_of(r, "timeZone").unwrap_or("")).time,
        };
        made.insert("startsAt".into(), json!(starts_at));
        for key in ["count", "until"] {
            if let Some(v) = r.get(key) {
                made.insert(key.into(), v.clone());
            }
        }
        made.insert("exceptDates".into(), json!([]));
        made.insert("durationMinutes".into(), json!(((end - start) as f64 / MINUTE as f64).round() as i64));
        recurrence = Value::Object(made);
    }
    let data = json!({ "start": iso_ms(start), "end": iso_ms(end), "timeZone": zone, "recurrence": recurrence });
    let occurrences = block_occurrences(&data, None)?;
    let Some(first) = occurrences.first() else { return Err(invalid("recurrence", "The rule gives no dates.").into()) };
    let last_end = occurrences.iter().map(|o| o.end).max().unwrap_or(i64::MIN);
    let mut out = Map::new();
    out.insert("start".into(), json!(iso_ms(first.start)));
    out.insert("end".into(), json!(iso_ms(first.end)));
    out.insert("timeZone".into(), json!(zone));
    out.insert("recurrence".into(), data.get("recurrence").cloned().unwrap_or(Value::Null));
    out.insert("lastEnd".into(), json!(iso_ms(last_end)));
    Ok(out)
}

async fn covered(ctx: &Ctx, db: &Db, place: &Place, data: &Value) -> Result<Value, Error> {
    let occurrences = block_occurrences(data, None)?;
    let owner = if str_of(data, "userId").is_some() {
        "user_ids && ARRAY[$3]::uuid[]"
    } else if str_of(data, "resourceId").is_some() {
        "resource_ids && ARRAY[$3]::uuid[]"
    } else {
        "calendar_id = $3"
    };
    let start = ms(str_of(data, "start").unwrap_or("")).unwrap_or(0);
    let last_end = ms(str_of(data, "lastEnd").unwrap_or("")).unwrap_or(0);
    let found: Vec<BookingRow> = rows(
        db,
        &format!(
            "SELECT {BOOKING_COLUMNS} FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND {owner} AND {}
       AND start_at < $5 AND coalesce(series_end_at, CASE WHEN recurrence IS NULL THEN end_at ELSE 'infinity'::timestamptz END) > $4
     ORDER BY start_at, id LIMIT 2000",
            live()
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(owner_key(data)), text(iso_ms(start)), text(iso_ms(last_end))],
    )
    .await?
    .iter()
    .map(BookingRow::from_row)
    .collect();
    struct Hit {
        row: BookingRow,
        start: i64,
        end: i64,
    }
    let mut hits: Vec<Hit> = Vec::new();
    let range = Range { from: Some(start), to: Some(last_end) };
    for row in found {
        let source = SeriesSource { start_at: row.start_at, end_at: row.end_at, recurrence: row.recurrence.as_ref(), exceptions: &row.exceptions };
        let mut hit: Option<(i64, i64)> = None;
        for o in held_times(&source, Some(range))? {
            if occurrences.iter().any(|b| b.start < o.end && o.start < b.end) {
                hit = Some((o.start, o.end));
                break;
            }
        }
        if let Some((start, end)) = hit {
            hits.push(Hit { row, start, end });
        }
    }
    let seen: HashSet<String> = visible_only(ctx, db, place, hits.iter().map(|h| h.row.clone()).collect()).await?.into_iter().map(|r| r.id).collect();
    let shown: Vec<&Hit> = hits.iter().filter(|h| seen.contains(&h.row.id)).collect();
    let hidden = hits.len() - shown.len();
    let count = hits.len();
    let elsewhere = held_elsewhere(db, data, &occurrences).await?;
    let here = (count > 0).then(|| {
        format!(
            "This time is blocked over {}: move or cancel {} if they should not go ahead.",
            if count == 1 { "an appointment, which keeps its time".to_owned() } else { format!("{count} appointments, which keep their times") },
            if count == 1 { "it" } else { "them" }
        )
    });
    let there = (elsewhere > 0).then(|| {
        format!(
            "{} the User is also booked or busy in another Sub-account; nothing there is moved.",
            if elsewhere == 1 { "At one of these times".to_owned() } else { format!("At {elsewhere} of these times") }
        )
    });
    let warning: Vec<String> = [here, there].into_iter().flatten().collect();
    Ok(json!({
        "bookings": shown.iter().take(100).map(|h| json!({ "id": h.row.id, "calendarId": h.row.calendar_id, "contactId": h.row.contact_id, "start": iso_ms(h.start), "end": iso_ms(h.end) })).collect::<Vec<_>>(),
        "hidden": hidden,
        "elsewhere": elsewhere,
        "warning": if warning.is_empty() { Value::Null } else { json!(warning.join(" ")) },
    }))
}

async fn held_elsewhere(db: &Db, data: &Value, occurrences: &[crate::availability::Occurrence]) -> Result<usize, Error> {
    let Some(user_id) = str_of(data, "userId") else { return Ok(0) };
    if occurrences.is_empty() {
        return Ok(0);
    }
    let from = occurrences.iter().map(|o| o.start).min().unwrap_or(i64::MAX);
    let to = occurrences.iter().map(|o| o.end).max().unwrap_or(i64::MIN);
    let held = busy_elsewhere(db, &[user_id.to_owned()], from, to).await?;
    Ok(occurrences.iter().filter(|o| held.iter().any(|h| h.start < o.end && o.start < h.end)).count())
}

async fn block_changed_elsewhere(ctx: &Ctx, db: &Db, blocks: &[&Value], now: i64) -> Result<(), Error> {
    tell_restored_clashes(ctx, db, &place_of(&ctx.tenant)?, now, &[]).await?;
    let users: Vec<(String, i64, i64)> = blocks
        .iter()
        .filter_map(|b| {
            let user_id = str_of(b, "userId")?;
            Some((user_id.to_owned(), ms(str_of(b, "start").unwrap_or("")).unwrap_or(0), ms(str_of(b, "lastEnd").unwrap_or("")).unwrap_or(0)))
        })
        .collect();
    if users.is_empty() {
        return Ok(());
    }
    let from = now.max(users.iter().map(|u| u.1).min().unwrap_or(i64::MAX));
    let to = users.iter().map(|u| u.2).max().unwrap_or(i64::MIN);
    let mut ids: Vec<String> = Vec::new();
    for (user_id, _, _) in &users {
        if !ids.contains(user_id) {
            ids.push(user_id.clone());
        }
    }
    recheck_elsewhere(db, &ids, from, to, false).await
}

fn block_event(ctx: &Ctx, kind: &str, obj: &Obj) {
    let d = &obj.data;
    let data = json!({
        "blockId": obj.id,
        "userId": null_or(d.get("userId")),
        "calendarId": null_or(d.get("calendarId")),
        "resourceId": null_or(d.get("resourceId")),
        "start": null_or(d.get("start")),
        "end": null_or(d.get("end")),
        "lastEnd": null_or(d.get("lastEnd")),
        "series": d.get("recurrence").is_some_and(|r| !r.is_null()),
    });
    ctx.activity.event(BusinessEventInput::new(format!("calendars.block.{kind}"), json_object(&data)));
}

fn block_data(title: Value, owner: Map<String, Value>, times: Map<String, Value>) -> Value {
    let mut data = Map::new();
    data.insert("title".into(), title);
    data.extend(owner);
    data.extend(times);
    Value::Object(data)
}

pub async fn block_off(input: &Value, ctx: &Ctx) -> Result<Obj, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let owner = owner_of(db, &place, input).await?;
    let data = block_data(null_or(input.get("title")), owner, times_of(input)?);
    lock_keys(db, &[owner_key(&data)]).await?;
    let made = insert_object(db, &place, kinds::BLOCK, &new_id(), &data, None).await?;
    block_changed_elsewhere(ctx, db, &[&made.data], ctx.now()).await?;
    log_object(ctx, None, &made);
    block_event(ctx, "created", &made);
    Ok(made)
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    require_own_time(&ctx, &input)?;
    require_seen(&ctx, db_of(&ctx)?, &place_of(&ctx.tenant)?, &input).await?;
    let made = block_off(&input, &ctx).await?;
    let covers = covered(&ctx, db_of(&ctx)?, &place_of(&ctx.tenant)?, &made.data).await?;
    Ok(with_covers(block_out(&made), covers))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let current = get_object(db, &place, kinds::BLOCK, str_of(&input, "id").unwrap_or(""), LOCK).await?;
    let d = &current.data;
    require_own_time(&ctx, d)?;
    require_seen(&ctx, db, &place, d).await?;
    let owner_asked = ["userId", "calendarId", "resourceId"].iter().any(|k| input.get(*k).is_some());
    let owner = if owner_asked {
        require_own_time(&ctx, &input)?;
        require_seen(&ctx, db, &place, &input).await?;
        owner_of(db, &place, &input).await?
    } else {
        let mut out = Map::new();
        for key in ["userId", "calendarId", "resourceId"] {
            out.insert(key.into(), null_or(d.get(key)));
        }
        out
    };
    let times_asked = ["start", "end", "local", "endLocal", "timeZone", "recurrence"].iter().any(|k| input.get(*k).is_some());
    let zone = str_of(&input, "timeZone").or_else(|| str_of(d, "timeZone")).unwrap_or("").to_owned();
    let next_times = if times_asked {
        let kept_rule = match d.get("recurrence") {
            Some(Value::Object(r)) => {
                let mut out = Map::new();
                for key in ["rule", "timeZone", "startsOn", "startsAt", "count", "until"] {
                    if let Some(v) = r.get(key) {
                        out.insert(key.into(), v.clone());
                    }
                }
                Value::Object(out)
            }
            _ => Value::Null,
        };
        let mut asked = Map::new();
        let start = match str_of(&input, "start") {
            Some(s) => Some(s.to_owned()),
            None if input.get("local").is_none() => str_of(d, "start").map(str::to_owned),
            None => None,
        };
        if let Some(start) = start {
            asked.insert("start".into(), json!(start));
        }
        if let Some(local) = input.get("local") {
            asked.insert("local".into(), local.clone());
        }
        let end = match str_of(&input, "end") {
            Some(e) => Some(e.to_owned()),
            None if input.get("endLocal").is_none() => {
                if input.get("start").is_none() && input.get("local").is_none() {
                    str_of(d, "end").map(str::to_owned)
                } else {
                    let mut given = Map::new();
                    for key in ["start", "local"] {
                        if let Some(v) = input.get(key) {
                            given.insert(key.into(), v.clone());
                        }
                    }
                    let at = start_of(&Value::Object(given), &zone)?.at;
                    let length = ms(str_of(d, "end").unwrap_or("")).unwrap_or(0) - ms(str_of(d, "start").unwrap_or("")).unwrap_or(0);
                    Some(iso_ms(at + length))
                }
            }
            None => None,
        };
        if let Some(end) = end {
            asked.insert("end".into(), json!(end));
        }
        if let Some(end_local) = input.get("endLocal") {
            asked.insert("endLocal".into(), end_local.clone());
        }
        asked.insert("timeZone".into(), json!(zone));
        asked.insert("recurrence".into(), input.get("recurrence").cloned().unwrap_or(kept_rule));
        times_of(&Value::Object(asked))?
    } else {
        let mut out = Map::new();
        for key in ["start", "end", "timeZone", "recurrence", "lastEnd"] {
            out.insert(key.into(), null_or(d.get(key)));
        }
        out
    };
    let title = input.get("title").cloned().unwrap_or_else(|| null_or(d.get("title")));
    let next = block_data(title, owner, next_times);
    if same_value(&next, d) {
        let covers = covered(&ctx, db, &place, d).await?;
        return Ok(kept(&ctx, with_covers(block_out(&current), covers)));
    }
    lock_keys(db, &[owner_key(d), owner_key(&next)]).await?;
    let saved = save_object(db, &place, &current, &next).await?;
    let span = |v: &Value| json!({ "s": null_or(v.get("start")), "e": null_or(v.get("end")), "l": null_or(v.get("lastEnd")), "r": null_or(v.get("recurrence")) });
    if owner_key(&next) != owner_key(d) || !same_value(&span(&next), &span(d)) {
        block_changed_elsewhere(&ctx, db, &[d, &next], ctx.now()).await?;
    }
    log_object(&ctx, Some(&current), &saved);
    block_event(&ctx, "updated", &saved);
    let covers = covered(&ctx, db, &place, &saved.data).await?;
    Ok(with_covers(block_out(&saved), covers))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let current = get_object(db, &place, kinds::BLOCK, str_of(&input, "id").unwrap_or(""), LOCK).await?;
    require_own_time(&ctx, &current.data)?;
    require_seen(&ctx, db, &place, &current.data).await?;
    let saved = save_object_at(db, &place, &current, &current.data, Some(&iso_ms(ctx.now()))).await?;
    block_changed_elsewhere(&ctx, db, &[&current.data], ctx.now()).await?;
    if let Some(calendar_id) = str_of(&current.data, "calendarId") {
        look_again(db, calendar_id, ctx.now()).await?;
    }
    log_object(&ctx, Some(&current), &saved);
    block_event(&ctx, "deleted", &saved);
    Ok(block_out(&saved))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let from_day = str_of(&input, "from").unwrap_or("");
    let to_day = str_of(&input, "to").unwrap_or("");
    if to_day < from_day {
        return Err(invalid("to", "The range ends before it starts.").into());
    }
    if days_between(from_day, to_day) > MAX_LIST_DAYS {
        return Err(invalid("to", format!("List at most {MAX_LIST_DAYS} days at a time.")).into());
    }
    let business = place_zone(db, &place).await?;
    let zone = str_of(&input, "timeZone").unwrap_or(&business);
    let from = resolve_local(from_day, "00:00", zone, None).at;
    let to = resolve_local(&add_days(to_day, 1), "00:00", zone, None).at;
    let ids_of = |key: &str| -> Vec<String> { input.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default() };
    let (user_ids, calendar_ids, resource_ids) = (ids_of("userIds"), ids_of("calendarIds"), ids_of("resourceIds"));
    let filtered = ["userIds", "calendarIds", "resourceIds"].iter().any(|k| input.get(*k).is_some());
    let wants = |d: &Value| -> bool {
        !filtered
            || str_of(d, "userId").is_some_and(|u| user_ids.iter().any(|x| x == u))
            || str_of(d, "calendarId").is_some_and(|c| calendar_ids.iter().any(|x| x == c))
            || str_of(d, "resourceId").is_some_and(|r| resource_ids.iter().any(|x| x == r))
    };
    let hidden = hidden_calendars(&ctx, db, &place).await?;
    let found: Vec<Obj> = list_objects(db, &place, kinds::BLOCK, Some(false), None)
        .await?
        .into_iter()
        .filter(|b| wants(&b.data) && !str_of(&b.data, "calendarId").is_some_and(|c| hidden.iter().any(|h| h == c)) && ms(str_of(&b.data, "start").unwrap_or("")).is_some_and(|s| s < to) && ms(str_of(&b.data, "lastEnd").unwrap_or("")).is_some_and(|l| l > from))
        .collect();
    let mut blocks: Vec<Value> = Vec::new();
    for b in &found {
        let occurrences: Vec<Value> = block_occurrences(&b.data, Some(Range { from: Some(from), to: Some(to) }))?
            .into_iter()
            .filter(|o| o.start < to && o.end > from)
            .map(|o| json!({ "start": iso_ms(o.start), "end": iso_ms(o.end) }))
            .collect();
        if occurrences.is_empty() {
            continue;
        }
        let mut out = block_seen(&ctx, block_out(b));
        if let Value::Object(map) = &mut out {
            map.insert("occurrences".into(), Value::Array(occurrences));
        }
        blocks.push(out);
    }
    Ok(json!({ "blocks": blocks, "ownOnly": ctx.visibility.only_assigned }))
}

pub fn tools() -> Vec<Tool> {
    let times = || -> Vec<(&'static str, Schema)> {
        vec![
            ("start", instant().optional()),
            ("end", instant().optional()),
            ("local", local_at().optional().describe("The start as a local date and time in timeZone.")),
            ("endLocal", local_at().optional().describe("The end as a local date and time in timeZone.")),
        ]
    };
    let mut create_fields: Vec<(&'static str, Schema)> = vec![("title", z::string().trim().min(1).max(200).default(json!("Blocked")))];
    create_fields.extend(owner_fields());
    create_fields.extend(times());
    create_fields.extend([("timeZone", time_zone()), ("recurrence", block_recurrence().optional())]);
    let mut update_fields: Vec<(&'static str, Schema)> = vec![("id", id()), ("title", z::string().trim().min(1).max(200).optional())];
    update_fields.extend(owner_fields());
    update_fields.extend(times());
    update_fields.extend([("timeZone", time_zone().optional()), ("recurrence", block_recurrence().nullable().optional())]);
    let with_covers_schema = || block().extend([("covers", covers())]);
    vec![
        Tool { input: z::object(create_fields), output: with_covers_schema(), handler: handler(create), ..defs::calendars_blocks_create() },
        Tool { input: z::object(update_fields), output: with_covers_schema(), handler: handler(update), ..defs::calendars_blocks_update() },
        Tool { input: z::object([("id", id())]), output: block(), handler: handler(remove), ..defs::calendars_blocks_delete() },
        Tool {
            input: z::object([
                ("from", local_date()),
                ("to", local_date()),
                ("timeZone", known_time_zone().optional().describe("The zone the dates are days in; the Sub-account's own when absent.")),
                ("userIds", z::array(id()).max(200).optional()),
                ("calendarIds", z::array(id()).max(200).optional()),
                ("resourceIds", z::array(id()).max(200).optional()),
            ]),
            output: z::object([
                ("blocks", z::array(block().extend([("occurrences", z::array(z::object([("start", instant()), ("end", instant())])))]))),
                ("ownOnly", z::boolean().describe("Whether the caller's Role covers their own time only.")),
            ]),
            handler: handler(list),
            ..defs::calendars_blocks_list()
        },
    ]
}
