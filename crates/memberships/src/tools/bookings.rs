// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::js::date_parse;
use madops_base::record::{EXAMPLE_ID, db_of, invalid, not_found, place_of, record_tool};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Map, Value, json};

use super::common::{ID, MEMBER, instant};
use super::portal::member_part;
use crate::access::member_here;
use crate::store::{MEMBERSHIPS, member_data};
use crate::util::iso;

const DAY_MS: i64 = 86_400_000;

fn portal_booking() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("calendarId", ID.clone()),
        ("startsAt", instant()),
        ("endsAt", instant()),
        ("status", z::string()),
        ("timeZone", z::string()),
        ("checkout", z::object([("id", ID.clone()), ("url", z::string()), ("expiresAt", instant())]).nullable()),
    ])
}

fn booking_out(b: &Value) -> Value {
    json!({
        "id": b["id"],
        "calendarId": b["calendarId"],
        "startsAt": b["start"],
        "endsAt": b["end"],
        "status": b["status"],
        "timeZone": b["timeZone"],
        "checkout": b.get("checkout").cloned().unwrap_or(Value::Null),
    })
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

fn map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

async fn next_free(ctx: &Ctx, calendar_id: &str, from: &str, time_zone: Option<&Value>) -> Result<Vec<String>, Error> {
    let day: String = from.chars().take(10).collect();
    let Some(start) = date_parse(&format!("{day}T00:00:00Z")) else { return Err(Error::other("Invalid time value")) };
    let until: String = iso(start + 13 * DAY_MS).chars().take(10).collect();
    let read = ctx.tools().call("calendars.slots.list", with_time_zone(map(json!({ "calendarId": calendar_id, "from": day, "to": until })), time_zone)).await?;
    let Some(data) = read.data() else { return Ok(Vec::new()) };
    let at = date_parse(from);
    Ok(data["slots"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter(|s| matches!((s["start"].as_str().and_then(date_parse), at), (Some(start), Some(at)) if start > at))
        .take(3)
        .map(|s| s["label"].as_str().unwrap_or("").to_owned())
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
        let mut asked = map(json!({ "filter": input.get("filter").cloned().unwrap_or(json!("upcoming")), "contactId": contact_id, "limit": 200 }));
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
    for id in calendar_ids(&portal.settings) {
        let cal = ctx.tools().call("calendars.get", json!({ "id": id })).await?;
        if let Some(data) = cal.data() {
            calendars.push(json!({ "id": id, "name": data["name"].as_str().unwrap_or("") }));
        }
    }
    Ok(json!({ "bookings": bookings.iter().map(booking_out).collect::<Vec<_>>(), "calendars": calendars }))
}

async fn slots(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    member_here(&ctx, db, &place).await?;
    let portal = member_part(db, &place, "bookings").await?;
    let calendar_id = input["calendarId"].as_str().unwrap_or("").to_owned();
    if !calendar_ids(&portal.settings).contains(&calendar_id) {
        return Err(not_found().into());
    }
    let from = input["from"].as_str().unwrap_or("");
    let to = input["to"].as_str().unwrap_or("");
    if let (Some(to_ms), Some(from_ms)) = (date_parse(&format!("{to}T00:00:00Z")), date_parse(&format!("{from}T00:00:00Z"))) {
        if to_ms - from_ms > 14 * DAY_MS {
            return Err(invalid("to", "Ask for at most two weeks of free times at once.").into());
        }
    }
    let read = ctx.tools().call("calendars.slots.list", with_time_zone(map(json!({ "calendarId": calendar_id, "from": from, "to": to })), input.get("timeZone"))).await?;
    let data = read.into_result().map_err(as_member)?;
    let slots: Vec<Value> = data["slots"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|x| json!({ "startsAt": x["start"], "endsAt": x["end"], "label": x["label"], "seatsLeft": x.get("seatsLeft").cloned().unwrap_or(Value::Null) }))
        .collect();
    Ok(json!({ "timeZone": data["timeZone"], "slots": slots }))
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
    let made = ctx
        .tools()
        .call("calendars.bookings.create", with_time_zone(map(json!({ "calendarId": calendar_id, "contactId": contact_id, "start": starts_at })), input.get("timeZone")))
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
    if input.get("cancel") == Some(&Value::Bool(true)) {
        let mut asked = map(json!({ "id": booking["id"] }));
        if let Some(reason) = input.get("reason") {
            asked.insert("reason".to_owned(), reason.clone());
        }
        let done = ctx.tools().call("calendars.bookings.cancel", Value::Object(asked)).await?.into_result().map_err(as_member)?;
        return Ok(booking_out(&done));
    }
    let Some(starts_at) = input.get("startsAt") else { return Ok(kept(&ctx, booking_out(&booking))) };
    let moved = ctx.tools().call("calendars.bookings.reschedule", json!({ "id": booking["id"], "start": starts_at })).await?.into_result().map_err(as_member)?;
    Ok(booking_out(&moved))
}

fn view() -> Permission {
    Permission { module: MEMBERSHIPS, action: RoleAction::View }
}

pub fn tools() -> Vec<Tool> {
    let list_tool = record_tool(Tool {
        name: "memberships.portal.bookings.list",
        title: "List my appointments",
        description: "A signed-in Member's own appointments (upcoming unless all), and the Calendars the business shows in the portal to book on. Not found while the portal's Appointments part is off.",
        input: z::object([("filter", z::enumeration(&["upcoming", "all"]).optional())]),
        output: z::object([("bookings", z::array(portal_booking())), ("calendars", z::array(z::object([("id", ID.clone()), ("name", z::string())])))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec!["calendars.bookings.list", "calendars.get"],
        examples: vec![json!({})],
        handler: handler(list),
        ..Tool::default()
    });
    let slots_tool = record_tool(Tool {
        name: "memberships.portal.bookings.slots",
        title: "Free times to book in the portal",
        description: "A signed-in Member reads the free times of a Calendar the business shows in the portal, between two local dates (at most two weeks), in their time zone, under the Calendar's own rules. A Calendar the portal does not show is not found.",
        input: z::object([("calendarId", ID.clone()), ("from", z::bounded_local_date()), ("to", z::bounded_local_date()), ("timeZone", z::string().max(64).optional())]),
        output: z::object([
            ("timeZone", z::string()),
            ("slots", z::array(z::object([("startsAt", instant()), ("endsAt", instant()), ("label", z::string()), ("seatsLeft", z::number().int().nullable())]))),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec!["calendars.slots.list"],
        examples: vec![json!({ "calendarId": EXAMPLE_ID, "from": "2027-06-15", "to": "2027-06-21" })],
        handler: handler(slots),
        ..Tool::default()
    });
    let create_tool = record_tool(Tool {
        name: "memberships.portal.bookings.create",
        title: "Book in the portal",
        description: "A signed-in Member books a Calendar the business shows in the portal, for their own Contact with their stored details, under the Calendar's own rules (its slots, and its payment through the Sub-account's Payment account). A time just taken is refused with the next free times. A Calendar the portal does not show is not found.",
        input: z::object([("calendarId", ID.clone()), ("startsAt", instant()), ("timeZone", z::string().max(64).optional())]),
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
        description: "A signed-in Member moves one of their own appointments to a new time (startsAt) or cancels it (cancel: true), under the Calendar's own rule on changes, which a refusal quotes. Another Contact's appointment is not found.",
        input: z::object([("id", ID.clone()), ("startsAt", instant().optional()), ("cancel", z::boolean().optional()), ("reason", z::string().max(1000).optional())]),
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
    vec![list_tool, slots_tool, create_tool, update_tool]
}
