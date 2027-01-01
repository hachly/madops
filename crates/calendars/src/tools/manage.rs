// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use std::collections::HashMap;
use madops_base::context::Ctx;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::json::iso_ms;
use madops_base::kit::bearer_text;
use madops_base::record::util::not_found;
use madops_base::record::{db_of, place_of, rows, text};
use madops_base::tool::{PublicToken, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::availability::occurrences_read;
use crate::booking::{booking_trashed, erased_among, given_out, load_booking, visit_with_names, with_names};
use crate::calendar::page_link;
use crate::defs;
use madops_base::shared::wall_clock::known_time_zone;
use crate::schemas::{id, instant, local_date, money, rest_to_pay as rest_to_pay_schema};
use crate::store::{Find, Obj, get_object, kinds};
use crate::tools::bookings::{BOOKING_TOKEN, PaidSoFar, agent_visitor, amount_micros, as_payments_has, money as money_value, money_from_date, money_if_cancelled, money_of_a_place, rest_to_pay, visit_anchor, visit_rows};
use crate::tools::common::{menu_of, str_of};
use crate::tools::pages::page_names;
use crate::tools::reminders::asked_to_confirm;
use crate::tools::visits::paid_by_visit;

fn cut_off(hours: Option<Option<f64>>, start: i64) -> Result<Option<String>, Error> {
    match hours {
        Some(hours) => Ok(hours.map(|h| iso_ms((start as f64 - h * 3_600_000.0).trunc() as i64))),
        None => Err(Error::other("Invalid time value")),
    }
}

fn hours_of(cal: &Obj) -> Option<Option<f64>> {
    cal.data.get("selfServiceUntilHours").map(Value::as_f64)
}

async fn read(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let booking_id = str_of(&input, "id").unwrap_or("").to_owned();
    let token = str_of(&input, "token").unwrap_or("");
    let found = rows(db, "SELECT public_token FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(&booking_id)]).await?;
    let matches = found.first().and_then(|f| f.str("public_token")).as_deref() == Some(token);
    if !matches || booking_trashed(db, &place, &booking_id).await? || erased_among(db, &place, std::slice::from_ref(&booking_id)).await?.contains(&booking_id) {
        return Err(ToolError::new(ErrorCode::Unauthenticated, "This link does not open that booking.").into());
    }
    let Some(row) = load_booking(db, &place, &booking_id).await? else { return Err(not_found().into()) };
    let cal = get_object(db, &place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let hours = hours_of(&cal);
    let place_money = money_of_a_place(&cal.data, &row, ctx.now());
    let names = page_names(db, &place).await;
    let now = ctx.now();
    let visit = visit_rows(db, &place, &row).await?;
    let paid = if row.status == "cancelled" { None } else { money_if_cancelled(db, &place, &row, visit.as_deref(), now).await? };
    let paid = as_payments_has(&ctx, paid).await?;
    let said = |paid: Option<PaidSoFar>| {
        paid.map(|p| {
            let mut said = json!({ "amount": money_value(if p.back > 0.0 { p.back } else { p.kept }, &p.currency), "refunded": p.back > 0.0 });
            if (!p.stays.is_empty() || p.promised > 0.0) && p.back > 0.0 && p.back < p.kept {
                said["kept"] = money_value(p.kept - p.back, &p.currency);
            }
            said
        })
    };
    let upcoming: Vec<Value> = if row.recurrence.is_some() && row.status != "cancelled" {
        let mut list: Vec<_> = occurrences_read(&row.occurrence_source(), None)?.into_iter().filter(|o| !o.cancelled && o.end > now).collect();
        list.sort_by_key(|o| o.start);
        list.iter()
            .map(|o| {
                let (alone, from_here) = money_from_date(&cal.data, &row, paid.as_ref(), o, now)?;
                Ok(json!({ "originalDate": o.original_date.clone().unwrap_or_default(), "start": iso_ms(o.start), "end": iso_ms(o.end), "changeUntil": cut_off(hours, o.start)?, "money": said(alone), "moneyFromHere": said(from_here), "paidWithVisit": paid_by_visit(&row, o.original_date.as_deref()) }))
            })
            .collect::<Result<_, Error>>()?
    } else {
        Vec::new()
    };
    let next = upcoming.first();
    let next_start = next.and_then(|n| str_of(n, "start")).and_then(madops_base::js::date_parse);
    let mut cals: HashMap<String, Obj> = HashMap::new();
    let cal_name = str_of(&cal.data, "name").map(str::to_owned);
    cals.insert(cal.id.clone(), cal);
    let mut services: Vec<Value> = Vec::new();
    let mut cut_offs: Vec<String> = Vec::new();
    for r in visit.iter().flatten() {
        let own = match cals.get(&r.calendar_id) {
            Some(own) => own.clone(),
            None => get_object(db, &place, kinds::CALENDAR, &r.calendar_id, Find { lock: false, trash: true }).await?,
        };
        let own_hours = hours_of(&own);
        services.push(json!({ "calendarId": r.calendar_id, "calendar": str_of(&own.data, "name"), "start": iso_ms(r.start_at), "end": iso_ms(r.end_at) }));
        if let Some(at) = cut_off(own_hours, r.start_at)? {
            cut_offs.push(at);
        }
        cals.insert(own.id.clone(), own);
    }
    cut_offs.sort();
    let shown = match &visit {
        None => &row,
        Some(visit) => visit_anchor(&row, visit),
    };
    let calendar = cals.get(&shown.calendar_id).and_then(|c| str_of(&c.data, "name").map(str::to_owned)).or(cal_name);
    let change_until = if !services.is_empty() {
        cut_offs.first().map(|c| json!(c)).unwrap_or(Value::Null)
    } else {
        match next {
            Some(next) => next.get("changeUntil").cloned().unwrap_or(Value::Null),
            None => json!(cut_off(hours, row.start_at)?),
        }
    };
    let resource = match cals.get(&shown.calendar_id) {
        Some(cal) => given_out(db, &place, &cal.data, shown).await?,
        None => String::new(),
    };
    let open = |c: &&Obj| c.deleted_at.is_none() && ["active", "published"].iter().all(|key| c.data.get(*key).is_some_and(madops_base::js::truthy));
    let menu = if row.visit_id.is_some() { menu_of(db, &place).await? } else { None };
    let link = menu.as_ref().or_else(|| cals.get(&shown.calendar_id).filter(open)).and_then(|page| page.slug.as_deref()).map(page_link);
    let location = &shown.location;
    let place_words = match str_of(location, "kind") {
        Some("address" | "customer") => location.get("address").cloned().unwrap_or(Value::Null),
        Some("video") => location.get("videoUrl").cloned().unwrap_or(Value::Null),
        _ => Value::Null,
    };
    let shown_start = next.and_then(|n| n.get("start")).and_then(Value::as_str).and_then(madops_base::js::date_parse).unwrap_or(shown.start_at);
    let booked = match next {
        Some(_) => occurrences_read(&row.occurrence_source(), None)?.iter().any(|o| o.start == shown_start && o.status == "booked"),
        None => shown.status == "booked",
    };
    let mut rest = rest_to_pay(db, &place, &row, now).await?;
    if let Some(rest) = rest.as_object_mut().filter(|_| paid.is_none()) {
        rest.shift_remove("refund");
    }
    let who = match &visit {
        Some(visit) => visit_with_names(db, &place, visit).await?,
        None => with_names(db, &place, shown, next_start.unwrap_or(shown.start_at)).await?,
    };
    Ok(json!({
        "business": names.business,
        "country": names.country,
        "calendarId": shown.calendar_id,
        "calendar": calendar,
        "start": next.and_then(|n| n.get("start").cloned()).unwrap_or_else(|| json!(iso_ms(shown.start_at))),
        "end": next.and_then(|n| n.get("end").cloned()).unwrap_or_else(|| json!(iso_ms(shown.end_at))),
        "timeZone": shown.time_zone,
        "cancelled": shown.status == "cancelled",
        "confirm": booked && shown_start > now && asked_to_confirm(shown, shown_start),
        "changeUntil": change_until,
        "paidWithVisit": paid_by_visit(shown, next.and_then(|n| str_of(n, "originalDate"))),
        "money": said(paid),
        "bookedFor": shown.booked_for,
        "places": shown.seats,
        "placeMoney": place_money,
        "rest": rest,
        "occurrences": upcoming,
        "visit": services,
        "where": place_words,
        "who": who,
        "resource": Some(resource).filter(|r| !r.is_empty()),
        "link": link,
    }))
}

pub async fn back_on_page(ctx: &Ctx, input: &Value) -> Result<Option<f64>, Error> {
    let page = read(json!({ "id": input["id"], "token": input["token"] }), ctx.clone()).await?;
    if page["cancelled"] == true {
        return Ok(None);
    }
    let money = if let Some(date) = str_of(input, "occurrenceDate") {
        let Some(on) = page["occurrences"].as_array().into_iter().flatten().find(|o| str_of(o, "originalDate") == Some(date)) else { return Ok(None) };
        &on[if input["scope"] == "following" { "moneyFromHere" } else { "money" }]
    } else {
        &page[if input.get("keepSeats").is_some() { "placeMoney" } else { "money" }]
    };
    Ok(Some(if money["refunded"] == true { amount_micros(money.get("amount")).unwrap_or(0.0) } else { 0.0 }))
}

fn paid_back() -> z::Schema {
    z::object([("amount", money()), ("refunded", z::boolean()), ("kept", money().optional().describe("What stays where only the amount goes back."))]).nullable()
}

pub fn tools() -> Vec<Tool> {
    let booking_token: Arc<dyn Fn(&Value) -> Option<PublicToken> + Send + Sync> = Arc::new(|input: &Value| Some(PublicToken { kind: BOOKING_TOKEN.to_owned(), value: str_of(input, "token").unwrap_or("").to_owned() }));
    vec![Tool {
        input: z::object([("id", id()), ("token", bearer_text(z::string().min(1).max(200)))]),
        output: z::object([
            ("business", z::string()),
            ("country", z::string().nullable()),
            ("calendarId", id()),
            ("calendar", z::string()),
            ("start", instant()),
            ("end", instant()),
            ("timeZone", known_time_zone()),
            ("cancelled", z::boolean()),
            ("confirm", z::boolean().describe("Whether a reminder asked the Contact to confirm this time and they haven't yet.")),
            ("changeUntil", instant().nullable()),
            ("paidWithVisit", z::boolean().describe("A visit from their class pack paid for it: it comes back when cancelled before changeUntil, and is used after.")),
            (
                "money",
                paid_back().describe("What of the money paid and still kept cancelling the whole booking now gives back by the Calendar's refund rule (refunded), or else what is kept; null when nothing is."),
            ),
            ("bookedFor", z::string().nullable().describe("Who comes, when it is not whoever booked.")),
            ("places", z::number().int().positive()),
            ("placeMoney", z::object([("amount", money()), ("refunded", z::boolean())]).nullable().describe("The same for giving back one place of several; null when it was not paid for.")),
            ("rest", rest_to_pay_schema().nullable()),
            (
                "occurrences",
                z::array(z::object([("originalDate", local_date()), ("start", instant()), ("end", instant()), ("changeUntil", instant().nullable()), ("money", paid_back()), ("moneyFromHere", paid_back()), ("paidWithVisit", z::boolean())]))
                    .describe("A series' occurrences still to come and not cancelled, in time order; none for a single booking. money: what cancelling it alone does with what was paid for it, null when nothing was; moneyFromHere: with it and all after. A visit that paid for it (paidWithVisit) comes back when cancelled before changeUntil."),
            ),
            (
                "visit",
                z::array(z::object([("calendarId", id()), ("calendar", z::string()), ("start", instant()), ("end", instant())])).describe(
                    "A service menu visit's services still on, in time order, each with its time: a move or cancel acts on them all, keeping them back to back. None for a booking booked alone, or one its visit has nothing else still on beside.",
                ),
            ),
            ("where", z::string().nullable()),
            ("who", z::string().nullable().describe("The people they meet.")),
            ("resource", z::string().nullable().describe("What the Calendar picked for them out of several, such as a room or a seat.")),
            ("link", z::string().nullable().describe("The page to book another time on; null when the Calendar takes no bookings there now.")),
        ]),
        visitor: agent_visitor(vec!["payments.payments.refundable"], true, booking_token),
        handler: handler(read),
        ..defs::calendars_bookings_manage_get()
    }]
}
