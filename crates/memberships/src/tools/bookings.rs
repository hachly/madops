// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::js::date_parse;
use madops_base::record::{EXAMPLE_ID, db_of, invalid, not_found, place_of, record_tool};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::shared::wall_clock::{date_of, day_in_words};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Map, Value, json};

use super::common::{ID, MEMBER, instant, money};
use super::portal::member_part;
use crate::access::member_here;
use crate::store::{MEMBERSHIPS, member_data};
use crate::util::iso;
use crate::visits::counted_by_date;
use madops_base::json::object_of as map;

const DAY_MS: i64 = 86_400_000;
const MANAGE_GET: &str = "calendars.bookings.manage-get";

fn paid_back() -> Schema {
    z::object([("amount", money()), ("refunded", z::boolean()), ("kept", money().optional().describe("What stays where only the amount goes back."))]).nullable()
}

fn portal_booking() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("occurrenceDate", z::bounded_local_date().nullable().describe("Which date of a series it is, to move or cancel that one; null for an appointment on its own.")),
        (
            "following",
            z::object([("count", z::number().int()), ("visitsBack", z::number().int()), ("money", paid_back())])
                .nullable()
                .describe("Of a series, what cancelling this date with every later one takes: how many appointments, the visits that come back now, and the money as in money; null when it is the last."),
        ),
        ("calendarId", ID.clone()),
        ("name", z::string().nullable().describe("The Calendar's name, in the list of appointments; null once the Calendar is deleted.")),
        ("startsAt", instant()),
        ("endsAt", instant()),
        ("status", z::string()),
        ("timeZone", z::string()),
        ("checkout", z::object([("id", ID.clone()), ("url", z::string()), ("expiresAt", instant())]).nullable()),
        ("changeUntil", instant().nullable().describe("In the list of appointments: until when the Member may still move it, or cancel it unless a visit paid for it; null when the Calendar sets no limit.")),
        ("visitBackUntil", instant().nullable().describe("A visit of theirs paid for it, and comes back when it is cancelled before this.")),
        (
            "money",
            paid_back().describe("What they paid for it, and whether cancelling it now gives it back; null when nothing is."),
        ),
        ("bookedFor", z::string().nullable().describe("Who comes, when it is not the Member.")),
        ("places", z::number().int()),
        ("placeMoney", z::object([("amount", money()), ("refunded", z::boolean())]).nullable().describe("As money, for giving back one place of several.")),
        (
            "visits",
            z::object([("used", z::number().int()), ("left", z::number().int().nullable()), ("until", z::string().nullable())])
                .nullable()
                .describe("Once booked: the visits it used and what is left (null: unlimited), until which day."),
        ),
    ])
}

fn booking_out(b: &Value) -> Value {
    json!({
        "id": b["id"],
        "occurrenceDate": b["occurrenceDate"],
        "following": null,
        "calendarId": b["calendarId"],
        "name": null,
        "startsAt": b["start"],
        "endsAt": b["end"],
        "status": b["status"],
        "timeZone": b["timeZone"],
        "checkout": b.get("checkout").filter(|c| !c.is_null()).or_else(|| b["payment"].get("checkout")).cloned().unwrap_or(Value::Null),
        "changeUntil": null,
        "visitBackUntil": null,
        "money": null,
        "bookedFor": b["bookedFor"],
        "places": b["seats"].as_i64().unwrap_or(1),
        "placeMoney": null,
        "visits": b.get("visits").cloned().unwrap_or(Value::Null),
    })
}

fn on_date(booking: &Value, date: &Value) -> Value {
    let mut one = booking.clone();
    if let Some(o) = booking["occurrences"].as_array().into_iter().flatten().find(|o| date.is_string() && o["originalDate"] == *date) {
        one["occurrenceDate"] = date.clone();
        for key in ["start", "end"].into_iter().filter(|key| o[key].is_string()) {
            one[key] = o[key].clone();
        }
    }
    one
}

fn series_date(out: &mut Value, read: &Value, now: i64) {
    let date = out["occurrenceDate"].as_str().unwrap_or("").to_owned();
    let coming: Vec<&Value> = read["occurrences"].as_array().into_iter().flatten().filter(|o| o["originalDate"].as_str().is_some_and(|d| *d >= *date)).collect();
    let Some(this) = coming.iter().find(|o| o["originalDate"] == *date) else { return };
    out["money"] = this["money"].clone();
    if coming.len() > 1 && coming.iter().all(|o| o["start"].as_str() >= this["start"].as_str()) {
        let back = |o: &&&Value| [&o["start"], &o["changeUntil"]].into_iter().filter_map(|at| at.as_str().and_then(date_parse)).all(|at| at >= now);
        let visits: i64 = coming.iter().filter(back).filter_map(|o| read["counted"][o["originalDate"].as_str()?].as_i64()).sum();
        out["following"] = json!({ "count": coming.len(), "visitsBack": visits, "money": this["moneyFromHere"] });
    }
}

fn slot_out(x: &Value) -> Value {
    json!({ "startsAt": x["start"], "endsAt": x["end"], "label": x["label"], "seatsLeft": x.get("seatsLeft").cloned().unwrap_or(Value::Null) })
}

fn slot_list() -> Schema {
    z::array(z::object([("startsAt", instant()), ("endsAt", instant()), ("label", z::string()), ("seatsLeft", z::number().int().nullable())]))
}

fn as_member(mut error: ToolError) -> Error {
    if let Some(fields) = error.fields.as_mut() {
        for f in fields.iter_mut() {
            if f.path == "start" || f.path == "local" {
                f.path = "startsAt".to_owned();
            }
        }
    }
    error.into()
}

fn with_time_zone(mut input: Map<String, Value>, time_zone: Option<&Value>) -> Value {
    if let Some(zone) = time_zone {
        input.insert("timeZone".to_owned(), zone.clone());
    }
    Value::Object(input)
}

async fn next_free(ctx: &Ctx, calendar_id: &str, from: &str, time_zone: Option<&Value>) -> Result<Vec<String>, Error> {
    let Some(at) = date_parse(from) else { return Err(Error::other("Invalid time value")) };
    let day = |at: i64| date_of(at, "UTC").into_string();
    let read = ctx.tools().call("calendars.slots.list", with_time_zone(map(json!({ "calendarId": calendar_id, "from": day(at - DAY_MS), "to": day(at + 13 * DAY_MS) })), time_zone)).await?;
    let Some(data) = read.data() else { return Ok(Vec::new()) };
    let asked = data["timeZone"].as_str().map(|zone| date_of(at, zone).into_string());
    Ok(data["slots"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter(|s| s["start"].as_str().and_then(date_parse).is_some_and(|start| start > at))
        .take(3)
        .map(|s| {
            let (label, date) = (s["label"].as_str().unwrap_or(""), s["local"]["date"].as_str());
            if date == asked.as_deref() { label.to_owned() } else { format!("{} at {label}", day_in_words(date.unwrap_or(""))) }
        })
        .collect())
}

async fn own_booking(ctx: &Ctx, id: &str, contact_id: &str) -> Result<Value, Error> {
    let booking = match ctx.tools().call("calendars.bookings.get", json!({ "id": id })).await?.into_result() {
        Ok(data) => data,
        Err(error) if matches!(error.code, ErrorCode::NotFound | ErrorCode::Forbidden) => return Err(not_found().into()),
        Err(error) => return Err(error.into()),
    };
    if booking["contactId"].as_str() != Some(contact_id) {
        return Err(not_found().into());
    }
    Ok(booking)
}

fn calendar_ids(settings: &Value) -> Vec<String> {
    settings["calendarIds"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    let portal = member_part(db, &place, "bookings").await?;
    let mut bookings = Vec::new();
    let mut cursor: Option<Value> = None;
    for _ in 0..5 {
        let mut asked = map(json!({ "filter": input.get("filter").cloned().unwrap_or(json!("upcoming")), "contactId": contact_id, "expand": "occurrences", "limit": 200 }));
        if let Some(cursor) = &cursor {
            asked.insert("cursor".to_owned(), cursor.clone());
        }
        let data = ctx.tools().call("calendars.bookings.list", Value::Object(asked)).await?.into_result()?;
        for item in data["bookings"].as_array().cloned().unwrap_or_default() {
            if item["contactId"].as_str() == Some(contact_id.as_str()) {
                bookings.push(item);
            }
        }
        match data.get("cursor") {
            Some(Value::Null) => break,
            next => cursor = next.cloned(),
        }
    }
    let mut calendars = Vec::new();
    let mut named: Map<String, Value> = Map::new();
    for id in calendar_ids(&portal.settings) {
        let cal = ctx.tools().call("calendars.get", json!({ "id": id })).await?;
        if let Some(data) = cal.data() {
            let takes = data["payment"].is_object();
            let price = if data["product"]["price"].is_object() { &data["product"]["price"] } else { &data["payment"]["price"] };
            let locations: Vec<Value> = data["locations"].as_array().into_iter().flatten().map(|l| json!({ "kind": l["kind"], "address": l["address"] })).collect();
            calendars.push(json!({
                "id": id,
                "name": data["name"].as_str().unwrap_or(""),
                "payment": takes.then(|| json!({ "price": price, "deposit": data["payment"]["deposit"], "restHoursBefore": data["payment"]["chargeRestHoursBefore"], "perHour": data["rental"]["perHour"] })),
                "locations": locations,
            }));
            named.insert(id, data.clone());
        }
    }
    let waits = ctx.tools().call("calendars.waitlist.list", json!({ "contactId": contact_id })).await?.into_result()?;
    let waiting: Vec<Value> = waits["waiting"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|w| json!({ "calendarId": w["calendarId"], "name": w["name"], "startsAt": w["start"], "endsAt": w["end"], "number": w["number"], "placeOpen": w["placeOpen"] }))
        .collect();
    let mut shown = Vec::new();
    let mut read: Map<String, Value> = Map::new();
    for b in &bookings {
        let mut out = booking_out(b);
        let id = b["calendarId"].as_str().unwrap_or("");
        if !named.contains_key(id) {
            let cal = ctx.tools().call("calendars.get", json!({ "id": id })).await?;
            named.insert(id.to_owned(), cal.data().cloned().unwrap_or(Value::Null));
        }
        out["name"] = named[id]["name"].clone();
        let hours = named[id]["selfServiceUntilHours"].as_f64();
        let closes = b["start"].as_str().and_then(date_parse).map(|at| json!(iso(at - (hours.unwrap_or(0.0) * 3_600_000.0) as i64)));
        if hours.is_some() {
            out["changeUntil"] = json!(closes);
        }
        if b["payment"]["visit"] == true {
            out["visitBackUntil"] = json!(closes);
        }
        let (series, paid) = (b["occurrenceDate"].is_string(), matches!(b["payment"]["status"].as_str(), Some("paid" | "part-paid")));
        if let (true, Some(token), true) = (series || paid, b["selfService"]["token"].as_str(), b["status"] != "cancelled") {
            let id = b["id"].as_str().unwrap_or("");
            if !read.contains_key(id) {
                let asked = ctx.tools().call(MANAGE_GET, json!({ "id": id, "token": token })).await?;
                let mut about = map(asked.data().cloned().unwrap_or(Value::Null));
                if series {
                    about.insert("counted".to_owned(), counted_by_date(db, &place, id).await?);
                }
                read.insert(id.to_owned(), about.into());
            }
            if series {
                series_date(&mut out, &read[id], ctx.now());
            } else {
                for key in ["money", "placeMoney"] {
                    out[key] = read[id][key].clone();
                }
            }
        }
        shown.push(out);
    }
    Ok(json!({ "bookings": shown, "waiting": waiting, "calendars": calendars }))
}

async fn slots(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    let portal = member_part(db, &place, "bookings").await?;
    let calendar_id = input["calendarId"].as_str().unwrap_or("").to_owned();
    let mut asked = map(json!({ "calendarId": calendar_id, "from": input["from"], "to": input["to"] }));
    if let Some(id) = input.get("bookingId").and_then(Value::as_str) {
        asked.insert("bookingId".to_owned(), own_booking(&ctx, id, &contact_id).await?["id"].clone());
        if let Some(date) = input.get("occurrenceDate") {
            asked.insert("occurrenceDate".to_owned(), date.clone());
        }
    } else if !calendar_ids(&portal.settings).contains(&calendar_id) {
        return Err(not_found().into());
    }
    let from = input["from"].as_str().unwrap_or("");
    let to = input["to"].as_str().unwrap_or("");
    if let (Some(to_ms), Some(from_ms)) = (date_parse(&format!("{to}T00:00:00Z")), date_parse(&format!("{from}T00:00:00Z"))) {
        if to_ms - from_ms > 14 * DAY_MS {
            return Err(invalid("to", "Ask for at most two weeks of free times at once.").into());
        }
    }
    let read = ctx.tools().call("calendars.slots.list", with_time_zone(asked, input.get("timeZone"))).await?;
    let data = read.into_result().map_err(as_member)?;
    let listed = |key: &str| data[key].as_array().into_iter().flatten().map(slot_out).collect::<Vec<_>>();
    let full = if input.get("bookingId").is_some() { Vec::new() } else { listed("full") };
    Ok(json!({ "timeZone": data["timeZone"], "slots": listed("slots"), "full": full }))
}

async fn wait(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    let portal = member_part(db, &place, "bookings").await?;
    let calendar_id = input["calendarId"].as_str().unwrap_or("").to_owned();
    let class = json!({ "calendarId": calendar_id, "contactId": contact_id, "start": input["startsAt"] });
    if input.get("leave") == Some(&Value::Bool(true)) {
        let done = ctx.tools().call("calendars.waitlist.leave", class).await?.into_result().map_err(as_member)?;
        let out = json!({ "number": null });
        return Ok(if done["left"] == true { out } else { kept(&ctx, out) });
    }
    if !calendar_ids(&portal.settings).contains(&calendar_id) {
        return Err(not_found().into());
    }
    let joined = ctx.tools().call("calendars.waitlist.join", class).await?.into_result().map_err(as_member)?;
    Ok(json!({ "number": joined["number"] }))
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    let portal = member_part(db, &place, "bookings").await?;
    let calendar_id = input["calendarId"].as_str().unwrap_or("").to_owned();
    if !calendar_ids(&portal.settings).contains(&calendar_id) {
        return Err(not_found().into());
    }
    let starts_at = input["startsAt"].as_str().unwrap_or("").to_owned();
    let mut asked = map(json!({ "calendarId": calendar_id, "contactId": contact_id, "start": starts_at }));
    if let Some(location) = input.get("location") {
        asked.insert("location".to_owned(), location.clone());
    }
    let made = ctx
        .tools()
        .call("calendars.bookings.create", with_time_zone(asked, input.get("timeZone")))
        .await?;
    match made.into_result() {
        Ok(data) => Ok(booking_out(&data)),
        Err(e) => {
            let taken = e.code == ErrorCode::InvalidInput && e.fields.as_ref().is_some_and(|f| f.iter().any(|f| f.path == "start" || f.path == "local"));
            if taken {
                let free = next_free(&ctx, &calendar_id, &starts_at, input.get("timeZone")).await?;
                let message = format!(
                    "{}{}",
                    e.message,
                    if free.is_empty() { " There are no free times in the next two weeks.".to_owned() } else { format!(" The next free times are {}.", free.join(", ")) }
                );
                return Err(ToolError::new(ErrorCode::InvalidInput, message.clone()).with_field("startsAt", message).into());
            }
            Err(as_member(e))
        }
    }
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    member_part(db, &place, "bookings").await?;
    let booking = own_booking(&ctx, input["id"].as_str().unwrap_or(""), &contact_id).await?;
    let date = &input["occurrenceDate"];
    let mut asked = map(json!({ "id": booking["id"] }));
    if date.is_string() {
        asked.insert("occurrenceDate".to_owned(), date.clone());
    }
    if input.get("cancel") == Some(&Value::Bool(true)) {
        if let Some(scope) = input.get("scope") {
            asked.insert("scope".to_owned(), scope.clone());
        }
        if let Some(reason) = input.get("reason") {
            asked.insert("reason".to_owned(), reason.clone());
        }
        if let Some(keep) = input.get("keepPlaces") {
            asked.insert("keepSeats".to_owned(), keep.clone());
        }
        let done = ctx.tools().call("calendars.bookings.cancel", Value::Object(asked)).await?.into_result().map_err(as_member)?;
        if !date.is_string() {
            return Ok(booking_out(&done));
        }
        let mut gone = on_date(&booking, date);
        gone["status"] = json!("cancelled");
        return Ok(booking_out(&gone));
    }
    let Some(starts_at) = input.get("startsAt") else { return Ok(kept(&ctx, booking_out(&on_date(&booking, date)))) };
    asked.insert("start".to_owned(), starts_at.clone());
    let moved = ctx.tools().call("calendars.bookings.reschedule", Value::Object(asked)).await?.into_result().map_err(as_member)?;
    Ok(booking_out(&on_date(&moved, date)))
}

fn view() -> Permission {
    Permission { module: MEMBERSHIPS, action: RoleAction::View }
}

pub fn tools() -> Vec<Tool> {
    let list_tool = record_tool(Tool {
        name: "memberships.portal.bookings.list",
        title: "List my appointments",
        description: "A signed-in Member's own appointments (upcoming unless all; each date of a series on its own), and the Calendars the business shows in the portal to book on. Not found while the portal's Appointments part is off.",
        input: z::object([("filter", z::enumeration(&["upcoming", "all"]).optional())]),
        output: z::object([("bookings", z::array(portal_booking())), ("calendars", z::array(z::object([
                ("id", ID.clone()),
                ("name", z::string()),
                ("payment", z::object([("price", money().nullable()), ("deposit", money().nullable()), ("restHoursBefore", z::number().int().nullable()), ("perHour", money().nullable())]).nullable().describe("What booking it costs; null when it takes no payment.")),
                ("locations", z::array(z::object([("kind", z::string()), ("address", z::string().nullable())])).describe("Where it meets; the Member picks when there are several.")),
            ]))),
            ("waiting", z::array(z::object([
                ("calendarId", ID.clone()),
                ("name", z::string()),
                ("startsAt", instant()),
                ("endsAt", instant()),
                ("number", z::number().int().describe("The Member's place in the list: 1 joined first.")),
                ("placeOpen", z::boolean().describe("A place opened: the first to book it gets it.")),
            ])).describe("Full classes the Member waits for a place in.")),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec!["calendars.bookings.list", MANAGE_GET, "calendars.get", "calendars.waitlist.list"],
        examples: vec![json!({})],
        handler: handler(list),
        ..Tool::default()
    });
    let slots_tool = record_tool(Tool {
        name: "memberships.portal.bookings.slots",
        title: "Free times to book in the portal",
        description: "A signed-in Member reads the free times of a Calendar the business shows in the portal, between two local dates (at most two weeks), in their time zone, under the Calendar's own rules. bookingId names one of their own appointments to move: the times are then the ones it can move to. A Calendar the portal does not show is not found.",
        input: z::object([("calendarId", ID.clone()), ("bookingId", ID.clone().optional()), ("occurrenceDate", z::bounded_local_date().optional().describe("With bookingId: which date of a series moves.")), ("from", z::bounded_local_date()), ("to", z::bounded_local_date()), ("timeZone", z::string().max(64).optional())]),
        output: z::object([
            ("timeZone", z::string()),
            ("slots", slot_list()),
            ("full", slot_list().describe("Classes with no place left, whose waiting list memberships.portal.bookings.wait joins.")),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec!["calendars.slots.list", "calendars.bookings.get"],
        examples: vec![json!({ "calendarId": EXAMPLE_ID, "from": "2027-06-15", "to": "2027-06-21" })],
        handler: handler(slots),
        ..Tool::default()
    });
    let create_tool = record_tool(Tool {
        name: "memberships.portal.bookings.create",
        title: "Book in the portal",
        description: "A signed-in Member books a Calendar the business shows in the portal, for their own Contact with their stored details, under the Calendar's own rules (its slots, and its payment through the Sub-account's Payment account, or a visit from their class pack or membership). A time just taken is refused with the next free times. A Calendar the portal does not show is not found.",
        input: z::object([
            ("calendarId", ID.clone()),
            ("startsAt", instant()),
            ("timeZone", z::string().max(64).optional()),
            ("location", z::object([("kind", z::enumeration(&["video", "phone", "address", "customer"])), ("phone", z::string().max(40).optional()), ("address", z::string().max(500).optional())]).optional()),
        ]),
        output: portal_booking(),
        tables: vec!["records", "bookings", "calendar_objects"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A booking is cancelled, not undone; the Member or staff cancel it under the Calendar's rules."),
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Create },
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec!["calendars.bookings.create", "calendars.slots.list"],
        examples: vec![json!({ "calendarId": EXAMPLE_ID, "startsAt": "2027-06-15T10:00:00Z" })],
        handler: handler(create),
        ..Tool::default()
    });
    let update_tool = record_tool(Tool {
        name: "memberships.portal.bookings.update",
        title: "Move or cancel my appointment",
        description: "A signed-in Member moves one of their own appointments to a new time (startsAt) or cancels it (cancel: true), under the Calendar's own rule on changes, which a refusal quotes. Of a series it moves or cancels the date occurrenceDate names, and scope says when a cancel reaches further; a cancel that names neither is refused. A class a visit paid for may be cancelled later than that, but its visit does not come back. Another Contact's appointment is not found.",
        input: z::object([
            ("id", ID.clone()),
            ("occurrenceDate", z::bounded_local_date().optional().describe("Which date of a series is meant.")),
            ("scope", z::enumeration(&["this", "following", "all"]).optional().describe("With cancel, for a series: 'this' date alone (as when left out), 'following' (it and every later one) or 'all'.")),
            ("startsAt", instant().optional()),
            ("cancel", z::boolean().optional()),
            ("keepPlaces", z::number().int().positive().optional().describe("With cancel: how many places it keeps, to give back only some of several.")), ("reason", z::string().max(1000).optional()),
        ]),
        output: portal_booking(),
        tables: vec!["records", "bookings"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("A moved booking is moved again; a cancelled one is booked again."),
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Edit },
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec!["calendars.bookings.get", "calendars.bookings.reschedule", "calendars.bookings.cancel"],
        examples: vec![json!({ "id": EXAMPLE_ID, "startsAt": "2027-06-16T10:00:00Z" }), json!({ "id": EXAMPLE_ID, "cancel": true })],
        handler: handler(update),
        ..Tool::default()
    });
    let wait_tool = record_tool(Tool {
        name: "memberships.portal.bookings.wait",
        title: "Wait for a place in a full class",
        description: "A signed-in Member joins the waiting list of a full class on a Calendar the business shows in the portal, and hears once when a place opens; the first to book it gets it. leave: true takes them off the list. Answers their number in the list, null once they left.",
        input: z::object([("calendarId", ID.clone()), ("startsAt", instant()), ("leave", z::boolean().optional())]),
        output: z::object([("number", z::number().int().nullable())]),
        tables: vec!["calendar_waitlist", "calendar_objects"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("Leaving the list takes back joining it, and joining it again takes back leaving."),
        permission: Permission { module: MEMBERSHIPS, action: RoleAction::Edit },
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec!["calendars.waitlist.join", "calendars.waitlist.leave"],
        examples: vec![json!({ "calendarId": EXAMPLE_ID, "startsAt": "2027-06-15T10:00:00Z" }), json!({ "calendarId": EXAMPLE_ID, "startsAt": "2027-06-15T10:00:00Z", "leave": true })],
        handler: handler(wait),
        ..Tool::default()
    });
    vec![list_tool, slots_tool, create_tool, update_tool, wait_tool]
}
