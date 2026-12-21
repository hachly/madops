// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, js_number};
use madops_base::kit::{NewPublicToken, add_public_token, count_visitor_sends, database_now};
use madops_base::record::access::require_kind_right;
use madops_base::record::country::{phone_country, place_locale, user_time_zones};
use madops_base::record::definitions::{NewLink, add_links, link_snapshot, links_to_kind, remove_links, standard_link_label};
use madops_base::record::kinds::standard_values;
use madops_base::record::state::{VisibleOptions, assignment_visibility, find_records, hold_records, lock_records, owner_partners_of, visible_record};
use madops_base::record::attachments::{CreatedBy, FilePut, OwnedFile, add_owned_file};
use madops_base::record::csv::{csv_cell, csv_file};
use madops_base::record::cursor::{ListAfter, ListPosition, input_key, read_position, write_list_position};
use madops_base::record::exports::{ExportHolds, HeldKeys, holds_json};
use madops_base::record::fields::{LoadFields, hidden_keys, load_fields};
use madops_base::record::filter::{FilterEnvOptions, QueryOptions, Reader, filter_env, query_records};
use madops_base::record::util::{changed, contact_display_name, forbidden, plural};
use madops_base::record::{Place, acting_user, db_of, invalid, json_object, not_found, place_of, rows, text};
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, schedule_event};
use madops_base::shared::email::normalise_email;
use madops_base::shared::form_fields::{FormField, answer_problems};
use madops_base::shared::phone::{contact_zone, example_phone, normalise_phone};
use madops_base::shared::postal_address::{address_answer, postal_address_of};
use madops_base::shared::wall_clock::days_then_hours;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{PublicToken, RoleAction, Tool, VisitorEntry, handler};
use madops_base::record::schemas::{json_param, list_param};
use madops_base::typed_secrets::proof_secret;
use madops_base::z;
use rand::RngExt;
use serde_json::{Map, Value, json};

use crate::availability::{
    Busy, Fit, FitOptions, NOT_TRASHED, Occurrence, OccurrenceRead, Range, SERIES_STATUSES, SeriesException, SeriesSegment, SeriesSource, Setting, outside_busy, occurrence_of, segment_at, series_status_at, with_segment, Team, available_starts, by_hand_team, calendar_open, fits, live, narrowed_by, occurrences_of, occurrences_read, on_grid, pool_of, round_robin_order, series_occurrences,
    setting_for, slots, teams_of, BusyRow, SeriesRule, SlotFound,
};
use crate::booking::{
    booking_out, booking_trashed, erased_among, notes_for, notes_of, occurrence_out, remove_reminders, series_span, take_under_contact, tells_changes, tells_contact, visible_booking, visible_only, visit_manage_link, bookings_taken, drop_passed,
    BOOKING_COLUMNS, BOOKING_KIND, BookingRow, OPPORTUNITY_KIND, OutsideNext, Versioned, booking_out_at, keep_link, keep_row_events, load_booking, log_booking, manage_link, occurrences_out, outside_changed,
    reminders_for, series_end, with_notices, with_opportunities, FACTS_PER_OCCURRENCE, ReminderContext, calendar_zone, contact_chose_zone, row_zone_for_contact, source_of, zone_for_contact,
};
use crate::calendar::{durations_of, page_link};
use crate::defs;
use crate::schemas::{
    SETTABLE_STATUSES, booking, booking_with_occurrences, local_start, local_when, money as money_schema, series_scope, booking_to_visitor, booking_to_visitor_with_occurrences, email_address, hours_narrowed, id, instant, local_date, local_time, person, recurrence, slot, time_zone, typed_phone, when,
};
use crate::store::{CALENDAR_TOKEN, Find, LOCK, Obj, PAGE_TOKEN, get_object, insert_object, kinds, list_objects, lock_keys, log_object, same_value, save_object};
use crate::sync::unpark_when;
use crate::time::{DAY, MINUTE, Span, add_days, days_between, local_of, resolve_local, rule_problem, spoken_clock, zone_name, Clock, Rule};
use crate::tools::common::{visitor_answer, add_ons_of, find_link, is_visitor, link_problem, menu_of, pass_on, pick_add_ons, self_service, start_of, str_of};
use crate::tools::confirmations::{FOLLOW_UP_DUE, plan_confirmation};
use crate::tools::elsewhere::{recheck_clashes_elsewhere, timed};

pub const VERIFY_USE: &str = "live-ai-agents.verify.use";
pub const CLOSE_CHECKOUT: &str = "payments.checkouts.close";
pub const PAYING_TOOLS: [&str; 5] = ["payments.checkouts.complete", "payments.checkout-pages.checked", "payments.events.receive", "payments.orders.mark-paid", "payments.orders.mark-unpaid"];
pub const LOOK_TOOL: &str = "payments.charges.look";
pub const PAID_RAISERS: [&str; 3] = ["visitor", "provider", "system"];
pub const REFUND_LOOK_TOOL: &str = "payments.refunds.look";
pub const BOOKING_TOKEN: &str = "calendars.booking";

pub fn set(data: &mut Value, key: &str, value: Value) {
    if let Value::Object(map) = data {
        map.insert(key.into(), value);
    }
}

pub fn strings_of(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

pub fn num(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64).unwrap_or(0.0)
}

pub async fn require_verified(ctx: &Ctx, contact_id: Option<&str>, made_by_agent: Option<&str>, created_at: Option<i64>, code: Option<&str>, action: Value) -> Result<Option<&'static str>, Error> {
    let tenant = &ctx.tenant;
    if let (Some(proven), Some(talking)) = (&tenant.contact_proven, &tenant.talking_to) {
        if contact_id == Some(talking.as_str()) {
            return Ok(if proven == "placed-call" { Some("placed-call") } else { None });
        }
    }
    let own = made_by_agent == Some(tenant.principal.id.as_str())
        && tenant.talking_to.as_deref().is_some_and(|t| contact_id == Some(t))
        && created_at.is_some_and(|at| ctx.now() - at < 3_600_000);
    if own {
        return Ok(None);
    }
    let refused = "A Live AI agent changes a booking only after the customer enters a one-time code sent to the number or email on file for this change.";
    let Some(code) = code else { return Err(ToolError::new(ErrorCode::Forbidden, refused).into()) };
    match ctx.tools().call(VERIFY_USE, json!({ "code": code, "action": action })).await?.into_result() {
        Ok(_) => Ok(None),
        Err(error) => Err(ToolError::new(ErrorCode::Forbidden, format!("{refused} {}", error.message)).into()),
    }
}

pub fn visitor_token(input: &Value) -> Option<PublicToken> {
    Some(match str_of(input, "linkToken") {
        Some(link) => PublicToken { kind: PAGE_TOKEN.into(), value: link.into() },
        None => PublicToken { kind: CALENDAR_TOKEN.into(), value: str_of(input, "calendarId").unwrap_or("").into() },
    })
}

pub fn visitor_entry(token: Arc<dyn Fn(&Value) -> Option<PublicToken> + Send + Sync>) -> VisitorEntry {
    VisitorEntry { turnstile: false, token, host: false, portal_host: false, form_on: None, may_call: Vec::new(), own_object: false, proves: None, allowed_hosts: None }
}

#[allow(clippy::too_many_arguments)]
pub async fn setting_of(ctx: &Ctx, db: &Db, place: &Place, calendar_id: &str, cal: &Value, from: i64, to: i64, now: i64, except_ids: &[String]) -> Result<Setting, Error> {
    let mut setting = setting_for(db, place, calendar_id, cal, from, to, now, except_ids).await?;
    setting.window = self_service(ctx);
    Ok(setting)
}

pub fn by_hand_for(ctx: &Ctx, setting: &Setting) -> Setting {
    let mut out = setting.clone();
    if !self_service(ctx) {
        out.by_hand = true;
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub fn slot_teams(ctx: &Ctx, cal: &Obj, setting: &Setting, teams: &[Team], times: &[Span], seats: i64, path: &str, keeps: &str) -> Result<Vec<Team>, Error> {
    if !self_service(ctx) {
        return Ok(teams.to_vec());
    }
    let offered: Vec<Team> = teams.iter().filter(|t| times.iter().all(|o| on_grid(setting, t, o.start))).cloned().collect();
    if !offered.is_empty() {
        return Ok(offered);
    }
    let first = teams.first().cloned().unwrap_or_default();
    for o in times {
        let fit = fits(setting, &first, o.start, o.end, seats, FitOptions::default());
        if matches!(fit.why, Some("hours" | "notice" | "window")) {
            return Err(refused(setting, &fit, o.start, o.end, path, keeps).into());
        }
    }
    let every = plural(num(cal.data.get("slotIntervalMinutes")) as i64, "minute");
    Err(invalid(path, format!("That start is not one of this Calendar's slots, which start every {every}.{keeps}")).into())
}

pub const MAX_SLOT_DAYS: i64 = 62;

pub async fn bookable_calendar(ctx: &Ctx, db: &Db, place: &Place, id: &str, staff_may_book_off: bool, linked: bool) -> Result<Obj, Error> {
    let cal = get_object(db, place, kinds::CALENDAR, id, Find::default()).await?;
    let visitor = self_service(ctx);
    let active = cal.data.get("active").is_some_and(madops_base::js::truthy);
    let published = cal.data.get("published").is_some_and(madops_base::js::truthy);
    if (!active && (visitor || !staff_may_book_off)) || (visitor && !published && !linked) {
        return Err(not_found().into());
    }
    Ok(cal)
}

pub struct Recipient {
    pub first_name: String,
    pub zone: Option<String>,
}

pub async fn recipient_of(ctx: &Ctx, contact_id: &str, first_name: Option<&str>, phone: Option<&str>) -> Result<Recipient, Error> {
    let typed = || Recipient { first_name: first_name.unwrap_or("").to_owned(), zone: contact_zone(None, phone, ctx.now()) };
    if is_visitor(ctx) {
        return Ok(typed());
    }
    let read = ctx.tools().call("contacts.get", json!({ "id": contact_id })).await?;
    let Some(contact) = read.data() else { return Ok(typed()) };
    let own = contact.get("firstName").and_then(Value::as_str).unwrap_or("");
    let name = match first_name {
        Some(f) if !f.is_empty() => f.to_owned(),
        _ => own.to_owned(),
    };
    Ok(Recipient { first_name: name, zone: contact_zone(contact.get("timeZone").and_then(Value::as_str), contact.get("phone").and_then(Value::as_str), ctx.now()) })
}

enum Sender {
    Undefined,
    Given(String),
    Null,
}

fn guest_sender(ctx: &Ctx) -> Sender {
    if is_visitor(ctx) {
        return Sender::Undefined;
    }
    if ctx.tenant.principal.kind == PrincipalKind::LiveAiAgent {
        return Sender::Given(format!("contact:{}", ctx.tenant.talking_to.clone().unwrap_or_else(|| ctx.tenant.principal.id.clone())));
    }
    Sender::Null
}

async fn guests_besides_booker(ctx: &Ctx, contact_id: Option<&str>, typed: Option<&str>, guests: &[Value]) -> Result<Vec<Value>, Error> {
    if guests.is_empty() {
        return Ok(Vec::new());
    }
    let address = |email: &str| madops_base::shared::js::to_lower(madops_base::shared::js::trim(email));
    let mut own: Vec<String> = typed.map(|t| vec![address(t)]).unwrap_or_default();
    if let Some(contact_id) = contact_id {
        if !is_visitor(ctx) {
            let read = ctx.tools().call("contacts.get", json!({ "id": contact_id })).await?;
            if let Some(email) = read.data().and_then(|d| d.get("email")).and_then(Value::as_str).filter(|e| !e.is_empty()) {
                own.push(address(email));
            }
        }
    }
    Ok(guests.iter().filter(|g| !own.contains(&address(g.get("email").and_then(Value::as_str).unwrap_or("")))).cloned().collect())
}

pub async fn own_zone(ctx: &Ctx) -> Result<String, Error> {
    if acting_user(&ctx.tenant).is_none() {
        return Ok("UTC".into());
    }
    let read = ctx.tools().call("users.preferences.get", json!({})).await?;
    Ok(read.data().and_then(|d| d.get("timeZone")).and_then(Value::as_str).unwrap_or("UTC").to_owned())
}

pub async fn usable_link(db: &Db, place: &Place, token: &str, calendar_id: &str, now: i64, on_problem: impl Fn(&str) -> Error) -> Result<Obj, Error> {
    let link = find_link(db, place, token).await?;
    let Some(link) = link.filter(|l| l.str("calendarId") == Some(calendar_id)) else { return Err(on_problem("This link no longer works.")) };
    if let Some(problem) = link_problem(&link, now) {
        return Err(on_problem(problem));
    }
    Ok(link)
}

fn slot_out(cal: &Value, found: &SlotFound, zone: &str) -> Value {
    let local = local_of(found.start, zone);
    let round_robin = cal.get("assignment").and_then(|a| a.get("mode")).and_then(Value::as_str) == Some("round-robin");
    let decided: Vec<String> = if !round_robin || found.team.user_ids.is_empty() { found.team.user_ids.clone() } else { Vec::new() };
    json!({
        "start": iso_ms(found.start),
        "end": iso_ms(found.end),
        "local": { "date": local.date, "time": local.time, "offset": local.offset },
        "label": format!("{} {}", local.time, zone_name(found.start, zone)),
        "seatsLeft": found.seats_left,
        "userIds": decided,
        "resourceIds": found.team.resource_ids,
    })
}

pub fn why(refusal: &str) -> &'static str {
    match refusal {
        "hours" => "That time is outside the hours this Calendar is open.",
        "notice" => "That time is too soon: the Calendar needs more notice.",
        "window" => "That time is too far ahead to book yet.",
        "full" => "That time is full: no seats are left.",
        "seats" => "Not enough seats are left then.",
        "day" => "That day is fully booked: pick another day.",
        _ => "That time is taken.",
    }
}

pub const FIND_FREE: &str = " Find a free time with calendars.slots.list.";

pub const OUTCOME_STATUSES: [&str; 2] = ["showed", "no-show"];

pub fn series_input() -> z::Schema {
    recurrence().extend([("count", z::number().int().positive().max(200.0).optional()), ("until", local_date().optional())])
}

fn js_round(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

pub fn series_rule_of(r: &Value, except_dates: Option<&Value>, start: i64, end: i64) -> Value {
    let zone = str_of(r, "timeZone").unwrap_or("");
    let mut out = Map::new();
    out.insert("rule".into(), r.get("rule").cloned().unwrap_or(Value::Null));
    out.insert("timeZone".into(), Value::String(zone.to_owned()));
    out.insert("startsOn".into(), r.get("startsOn").cloned().unwrap_or(Value::Null));
    out.insert("startsAt".into(), match r.get("startsAt").filter(|v| !v.is_null()) {
        Some(v) => v.clone(),
        None => Value::String(local_of(start, zone).time),
    });
    if let Some(count) = r.get("count") {
        out.insert("count".into(), count.clone());
    }
    if let Some(until) = r.get("until") {
        out.insert("until".into(), until.clone());
    }
    out.insert("exceptDates".into(), except_dates.cloned().unwrap_or_else(|| json!([])));
    out.insert("durationMinutes".into(), json!(js_round((end - start) as f64 / MINUTE as f64)));
    Value::Object(out)
}

fn clashes(loose: &Setting, teams: &[Team], o: &Occurrence, seats: i64) -> bool {
    !teams.iter().any(|t| fits(loose, t, o.start, o.end, seats, FitOptions::default()).ok)
}

pub fn keeps_time(ctx: &Ctx, what: &str) -> String {
    let picks = !is_visitor(ctx) && ctx.tenant.principal.kind != PrincipalKind::LiveAiAgent;
    format!(" The {what} keeps its time.{}", if picks { FIND_FREE } else { "" })
}

const MEMBERS_OFF: &str = "That time is outside the weekly hours of who this Calendar books, though the Calendar is open then.";

pub fn refused(setting: &Setting, fit: &Fit, start: i64, end: i64, path: &str, keeps: &str) -> ToolError {
    if fit.why == Some("seats") {
        if let Some(left) = fit.seats_left {
            return invalid("seats", format!("Only {} {} left then.{keeps}", plural(left, "seat"), if left == 1 { "is" } else { "are" }));
        }
    }
    let reason = if fit.why == Some("hours") && calendar_open(setting, start, end) { MEMBERS_OFF } else { why(fit.why.unwrap_or("busy")) };
    invalid(path, format!("{reason}{keeps}"))
}

pub fn for_service(name: &str, error: ToolError) -> ToolError {
    let message = format!("{name}: {}", error.message);
    let fields = error.fields.clone().map(|fields| fields.into_iter().map(|f| FieldProblem::new(f.path, message.clone())).collect());
    ToolError { message, fields, ..error }
}

const NO_ONE_FREE: &str = "No one who takes these bookings is free then.";

#[allow(clippy::too_many_arguments)]
pub fn refusal(setting: &Setting, teams: &[Team], start: i64, end: i64, seats: i64, path: &str, round_robin: bool, keeps: &str) -> ToolError {
    let first = teams.first().cloned().unwrap_or_default();
    let fit = fits(setting, &first, start, end, seats, FitOptions::default());
    if round_robin && teams.len() > 1 && (fit.why == Some("busy") || fit.why.is_none()) {
        return invalid(path, format!("{NO_ONE_FREE}{keeps}"));
    }
    refused(setting, &fit, start, end, path, keeps)
}

pub fn taken_refusal(cal: &Obj, teams: &[Team], path: &str, round_robin: bool) -> ToolError {
    if round_robin && teams.len() > 1 {
        return invalid(path, NO_ONE_FREE);
    }
    invalid(path, if num(cal.data.get("seats")) > 1.0 { why("full") } else { why("busy") })
}

pub fn taken_on_move(ctx: &Ctx, cal: &Obj, path: &str, keeps: &str) -> Option<ToolError> {
    is_visitor(ctx).then(|| invalid(path, format!("{}{keeps}", if num(cal.data.get("seats")) > 1.0 { why("full") } else { why("busy") })))
}

pub fn narrowed_out(narrowed: &Team) -> Value {
    let count = narrowed.user_ids.len() + narrowed.resource_ids.len();
    if count == 0 {
        return Value::Null;
    }
    let who = [
        if narrowed.user_ids.is_empty() { String::new() } else { plural(narrowed.user_ids.len() as i64, "User") },
        if narrowed.resource_ids.is_empty() { String::new() } else { plural(narrowed.resource_ids.len() as i64, "Resource") },
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" and ");
    json!({
        "userIds": narrowed.user_ids,
        "resourceIds": narrowed.resource_ids,
        "note": format!("Part of the time this Calendar is open is outside the weekly hours of {who} it books, so no slot is offered then."),
    })
}

pub fn money(amount_micros: f64, currency: &str) -> Value {
    json!({ "amountMicros": madops_base::z::number_value(amount_micros), "currency": currency })
}

fn rental_lines(cal: &Value, start: i64, end: i64, zone: &str) -> Vec<Value> {
    let Some(rental) = cal.get("rental").filter(|r| r.is_object()) else { return Vec::new() };
    let per_day = rental.get("perDay").filter(|p| !p.is_null());
    let split = days_then_hours(start, end, zone, per_day.is_some());
    let per_hour = rental.get("perHour").cloned().unwrap_or(Value::Null);
    let amount = split.days as f64 * per_day.map_or(0.0, |p| num(p.get("amountMicros"))) + split.hours as f64 * num(per_hour.get("amountMicros"));
    let words = [if split.days != 0 { plural(split.days, "day") } else { String::new() }, if split.hours != 0 { plural(split.hours, "hour") } else { String::new() }]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" and ");
    vec![json!({ "kind": "rental", "name": format!("{}: {words}", str_of(cal, "name").unwrap_or("")), "amount": money(amount, str_of(&per_hour, "currency").unwrap_or("")) })]
}

fn line_path(kind: &str) -> &'static str {
    match kind {
        "service" => "services",
        "add-on" => "addOnIds",
        "product" => "productIds",
        _ => "calendarId",
    }
}

pub fn total_of(lines: &[Value]) -> Result<Value, Error> {
    let Some(first) = lines.first() else { return Ok(Value::Null) };
    let currency = first.get("amount").and_then(|a| a.get("currency")).and_then(Value::as_str).unwrap_or("");
    if let Some(other) = lines.iter().find(|l| l.get("amount").and_then(|a| a.get("currency")).and_then(Value::as_str).unwrap_or("") != currency) {
        let theirs = other.get("amount").and_then(|a| a.get("currency")).and_then(Value::as_str).unwrap_or("");
        return Err(invalid(
            line_path(str_of(other, "kind").unwrap_or("")),
            format!("{} is priced in {theirs}, but this booking is in {currency}; a booking's prices must all be in one currency.", str_of(other, "name").unwrap_or("")),
        )
        .into());
    }
    Ok(money(lines.iter().map(|l| num(l.get("amount").and_then(|a| a.get("amountMicros")))).sum(), currency))
}

pub fn no_payment() -> Value {
    json!({ "status": "none", "paymentAccountId": null, "paymentIds": [], "paid": null, "due": null, "refunded": null })
}

fn booked_as_of(input: &Value, link: Option<&Obj>) -> Value {
    let link_contact = link.and_then(|l| l.str("contactId")).is_some_and(|c| !c.is_empty());
    let Some(person) = input.get("person") else { return Value::Null };
    if link_contact || input.get("contactId").is_some() {
        return Value::Null;
    }
    let last_name = person.get("lastName").and_then(Value::as_str).map(|l| madops_base::shared::js::trim(l).to_owned()).unwrap_or_default();
    let email = person.get("email").and_then(Value::as_str).and_then(normalise_email);
    let mut out = Map::new();
    out.insert("firstName".into(), Value::String(madops_base::shared::js::trim(str_of(person, "firstName").unwrap_or("")).to_owned()));
    out.insert("lastName".into(), if last_name.is_empty() { Value::Null } else { Value::String(last_name) });
    if let Some(email) = email {
        out.insert("email".into(), Value::String(email));
    }
    Value::Object(out)
}

pub fn booked_from(ctx: &Ctx, asked: Option<&str>) -> &'static str {
    match ctx.tenant.principal.kind {
        PrincipalKind::Visitor => {
            if asked == Some("embed") {
                "embed"
            } else {
                "booking-page"
            }
        }
        PrincipalKind::Member => "client-portal",
        PrincipalKind::LiveAiAgent | PrincipalKind::ConnectedAssistant | PrincipalKind::InAppAssistant | PrincipalKind::Routine => "ai-agent",
        PrincipalKind::Workflow => "workflow",
        PrincipalKind::App => "app",
        _ => "staff",
    }
}

fn kept_zone(ctx: &Ctx, row: &BookingRow, asked: String) -> String {
    if contact_chose_zone(&source_of(row)) && !self_service(ctx) { row.time_zone.clone() } else { asked }
}

pub struct Token {
    pub value: String,
    pub expires_at: Option<i64>,
}

pub struct NewBooking<'a> {
    pub id: String,
    pub calendar_id: String,
    pub contact_id: String,
    pub status: &'a str,
    pub start: i64,
    pub end: i64,
    pub zone: String,
    pub seats: i64,
    pub guests: Vec<Value>,
    pub team: Team,
    pub cal: &'a Value,
    pub rule: Option<Value>,
    pub series_end: Option<i64>,
    pub hold_expires_at: Option<i64>,
    pub payment: Value,
    pub location: Value,
    pub lines: Vec<Value>,
    pub total: Value,
    pub reminders: Vec<Value>,
    pub answers: Value,
    pub link_id: Option<String>,
    pub visit_id: Option<String>,
    pub token: Token,
    pub import_key: Option<String>,
    pub source: Option<String>,
    pub title: Option<String>,
    pub booked_as: Value,
}

fn json_or_null(v: &Value) -> Param {
    if v.is_null() { Param::Null } else { Param::json(v) }
}

fn ms_param(ms: Option<i64>) -> Param {
    ms.map_or(Param::Null, |at| text(&iso_ms(at)))
}

pub async fn insert_booking(db: &Db, place: &Place, b: NewBooking<'_>, now: i64) -> Result<BookingRow, Error> {
    db.execute(
        &format!("INSERT INTO records (sub_account_id, account_id, kind, id) VALUES ($1, $2, '{BOOKING_KIND}', $3)"),
        &[text(&place.sub_account_id), text(&place.account_id), text(&b.id)],
    )
    .await?;
    let source = b.source.clone().or_else(|| b.import_key.as_ref().map(|_| "import".to_owned()));
    db.query(
        "INSERT INTO bookings (sub_account_id, account_id, id, calendar_id, contact_id, status, start_at, end_at, time_zone, seats, guests, user_ids, resource_ids,
       buffer_before, buffer_after, recurrence, series_end_at, hold_expires_at, payment, location, lines, total, reminders, answers, link_id, visit_id, public_token,
       imported, import_key, source, title, occurrence_facts, booked_as, synced_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11::jsonb, $12::uuid[], $13::uuid[], $14, $15, $16::jsonb, $17, $18, $19::jsonb, $20::jsonb, $21::jsonb,
       $22::jsonb, $23::jsonb, $24::jsonb, $25, $26, $27, $28, $29, $30, $31, $16::jsonb IS NOT NULL, $32::jsonb,
       CASE WHEN cardinality($12::uuid[]) = 0 THEN now() END) RETURNING synced_at IS NULL AS pending",
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(&b.id),
            text(&b.calendar_id),
            text(&b.contact_id),
            text(b.status),
            text(&iso_ms(b.start)),
            text(&iso_ms(b.end)),
            text(&b.zone),
            Param::from(b.seats),
            Param::json(&Value::Array(b.guests.clone())),
            Param::array(&b.team.user_ids),
            Param::array(&b.team.resource_ids),
            Param::from(num(b.cal.get("bufferBeforeMinutes")) as i64),
            Param::from(num(b.cal.get("bufferAfterMinutes")) as i64),
            b.rule.as_ref().map_or(Param::Null, Param::json),
            ms_param(b.series_end),
            ms_param(b.hold_expires_at),
            Param::json(&b.payment),
            Param::json(&b.location),
            Param::json(&Value::Array(b.lines.clone())),
            json_or_null(&b.total),
            Param::json(&Value::Array(b.reminders.clone())),
            Param::json(&b.answers),
            Param::from(b.link_id.clone()),
            Param::from(b.visit_id.clone()),
            text(&b.token.value),
            Param::from(b.import_key.is_some()),
            Param::from(b.import_key.clone()),
            Param::from(source),
            Param::from(b.title.clone()),
            if madops_base::js::truthy(&b.booked_as) { Param::json(&b.booked_as) } else { Param::Null },
        ],
    )
    .await?;
    add_public_token(db, &NewPublicToken { kind: BOOKING_TOKEN.to_owned(), value: Some(b.token.value.clone()), expires_at: b.token.expires_at, uuid: false }).await?;
    keep_link(db, &b.id).await?;
    let Some(row) = load_booking(db, place, &b.id).await? else { return Err(Error::other("a new booking came back empty")) };
    keep_row_events(db, &row, now).await?;
    Ok(row)
}

pub async fn update_booking(db: &Db, place: &Place, row: &BookingRow, now: i64) -> Result<Versioned, Error> {
    let changed = outside_changed(&OutsideNext { status: "$4", start: "$5", end: "$6", recurrence: "$8::jsonb", exceptions: "$9::jsonb" });
    let sql = format!(
        "UPDATE bookings SET status = $4, start_at = $5, end_at = $6, time_zone = $7, recurrence = $8::jsonb, exceptions = $9::jsonb, series_end_at = $10,
       hold_expires_at = $11, payment = $12::jsonb, reminders = $13::jsonb, answers = $14::jsonb, cancelled_at = $15, reschedules = coalesce($16, reschedules), title = $17,
       notices = coalesce($18::jsonb, notices), {FACTS_PER_OCCURRENCE},
       synced_at = CASE WHEN {changed} THEN NULL ELSE synced_at END,
       sync_attempts = CASE WHEN {changed} THEN 0 ELSE sync_attempts END,
       {}
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND ($19::boolean OR erased_at IS NULL)",
        unpark_when(&changed)
    );
    let written = db
        .execute(
            &sql,
            &[
                text(&place.sub_account_id),
                text(&place.account_id),
                text(&row.id),
                text(&row.status),
                text(&iso_ms(row.start_at)),
                text(&iso_ms(row.end_at)),
                text(&row.time_zone),
                if row.recurrence.is_none() { Param::Null } else { Param::json(&row.recurrence_raw) },
                Param::json(&row.exceptions_raw),
                ms_param(row.series_end_at),
                ms_param(row.hold_expires_at),
                Param::json(&row.payment),
                Param::json(&row.reminders),
                Param::json(&row.answers),
                ms_param(row.cancelled_at),
                Param::from(row.reschedules),
                Param::from(row.title.clone()),
                if row.notices.is_array() { Param::json(&row.notices) } else { Param::Null },
                Param::from(row.erased_at.is_some()),
            ],
        )
        .await?;
    if written == 0 {
        return Err(not_found().into());
    }
    if row.public_token.is_some() {
        keep_link(db, &row.id).await?;
    }
    let bumped = rows(db, "UPDATE records SET version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version", &[text(&place.sub_account_id), text(&place.account_id), text(&row.id)]).await?;
    let Some(saved) = load_booking(db, place, &row.id).await? else { return Err(not_found().into()) };
    keep_row_events(db, &saved, now).await?;
    Ok(Versioned { row: saved, version: bumped.first().and_then(|b| b.str("version")).and_then(|v| v.parse().ok()).unwrap_or(1) })
}

#[allow(clippy::too_many_arguments)]
pub async fn refuse_double_booking(ctx: &Ctx, db: &Db, place: &Place, calendar_id: &str, contact_id: &str, occurrences: &[Occurrence], except: &[String], path: &str, taken: Option<ToolError>) -> Result<(), Error> {
    let first = occurrences.iter().map(|o| o.start).min().unwrap_or(i64::MAX);
    let last = occurrences.iter().map(|o| o.end).max().unwrap_or(i64::MIN);
    let found = rows(
        db,
        &format!(
            "SELECT {BOOKING_COLUMNS} FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND calendar_id = $3 AND contact_id = $4 AND {}
       AND start_at < $6 AND coalesce(series_end_at, CASE WHEN recurrence IS NULL THEN end_at ELSE 'infinity'::timestamptz END) > $5 AND NOT (id = ANY ($7::uuid[]))",
            live()
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(calendar_id), text(contact_id), text(&iso_ms(first)), text(&iso_ms(last)), Param::array(except)],
    )
    .await?;
    for row in found.iter().map(BusyRow::from_row) {
        for theirs in occurrences_of(&row.series(), None)? {
            if theirs.state == "cancelled" {
                continue;
            }
            if occurrences.iter().any(|o| o.start < theirs.end && theirs.start < o.end) {
                if let Some(taken) = taken {
                    return Err(taken.into());
                }
                return Err(invalid(path, if self_service(ctx) { why("busy") } else { "This Contact already has a booking on this Calendar then." }).into());
            }
        }
    }
    Ok(())
}

pub async fn opportunity_locked_first(db: &Db, place: &Place, booking_id: &str, opportunity_id: &str) -> Result<bool, Error> {
    let booked = rows(db, "SELECT contact_id FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(booking_id)]).await?;
    let Some(contact_id) = booked.first().map(|r| r.string("contact_id")) else { return Ok(false) };
    Ok(owner_partners_of(db, place, &[contact_id]).await?.contains(opportunity_id))
}

pub async fn take_booked(db: &Db, place: &Place, contact_id: &str, opportunity_id: Option<&str>) -> Result<(), Error> {
    if let Some(opportunity_id) = opportunity_id {
        if owner_partners_of(db, place, &[contact_id.to_owned()]).await?.contains(opportunity_id) {
            lock_records(db, place, &[contact_id.to_owned(), opportunity_id.to_owned()]).await?;
            return Ok(());
        }
    }
    hold_records(db, place, &[contact_id.to_owned()]).await?;
    if let Some(opportunity_id) = opportunity_id {
        lock_records(db, place, &[opportunity_id.to_owned()]).await?;
    }
    Ok(())
}

pub async fn opportunity_for(ctx: &Ctx, db: &Db, place: &Place, id: &str, contact_id: Option<&str>, lock: bool) -> Result<String, Error> {
    if self_service(ctx) {
        return Err(invalid("opportunityId", "A booking page links no Opportunity; staff link one to the appointment.").into());
    }
    let message = "The selected Opportunity could not be found.";
    let missing = || -> Error { ToolError::new(ErrorCode::NotFound, message).with_field("opportunityId", message).into() };
    let record = match visible_record(ctx, place, id, VisibleOptions { lock, trash: false }).await {
        Ok(record) => record,
        Err(Error::Tool(e)) if e.code == ErrorCode::NotFound => return Err(missing()),
        Err(other) => return Err(other),
    };
    if record.kind != OPPORTUNITY_KIND {
        return Err(missing());
    }
    require_kind_right(ctx, place, OPPORTUNITY_KIND, RoleAction::Edit, None, None).await?;
    if let Some(contact_id) = contact_id {
        let values = standard_values(db, place, OPPORTUNITY_KIND, &[record.id.clone()], &["contactId".to_owned()], false).await?;
        let owner = values.get(&record.id).and_then(|v| v.get("contactId")).and_then(Value::as_str).map(str::to_owned);
        if owner.as_deref() != Some(contact_id) {
            return Err(invalid("opportunityId", "That Opportunity is another Contact's: an appointment links only an Opportunity of the Contact it books.").into());
        }
    }
    Ok(record.id)
}

pub async fn link_opportunity(ctx: &Ctx, db: &Db, place: &Place, booking_id: &str, contact_id: &str, opportunity_id: Option<&str>, replace: bool) -> Result<(), Error> {
    if opportunity_id.is_none() && !replace {
        return Ok(());
    }
    let target = match opportunity_id {
        None => None,
        Some(id) => Some(opportunity_for(ctx, db, place, id, Some(contact_id), true).await?),
    };
    let existing = if replace { links_to_kind(db, place, booking_id, OPPORTUNITY_KIND).await? } else { Vec::new() };
    let stale: Vec<_> = existing.iter().filter(|l| Some(&l.other_id) != target.as_ref()).collect();
    let stale_ids: Vec<String> = stale.iter().map(|l| l.link.id.clone()).collect();
    for gone in remove_links(db, place, &stale_ids).await? {
        let was = stale.iter().find(|l| l.link.id == gone.id);
        let before = was.map(|w| (link_snapshot(&w.link), w.link.version));
        changed(ctx, "link", &gone.id, before.as_ref().map(|(v, n)| (v, *n)), (&link_snapshot(&gone), gone.version));
    }
    let Some(target) = target else { return Ok(()) };
    if existing.iter().any(|l| l.other_id == target) {
        return Ok(());
    }
    let label = standard_link_label(ctx, db, place, "Appointment", "Opportunity", BOOKING_KIND, OPPORTUNITY_KIND).await?;
    let pair = if label.from_kind == OPPORTUNITY_KIND {
        NewLink { from_id: target.clone(), to_id: booking_id.to_owned(), label_id: label.id.clone() }
    } else {
        NewLink { from_id: booking_id.to_owned(), to_id: target.clone(), label_id: label.id.clone() }
    };
    for made in add_links(db, place, &[pair]).await? {
        changed(ctx, "link", &made.id, None, (&link_snapshot(&made), made.version));
    }
    Ok(())
}

pub async fn keep_follow_up(db: &Db, place: &Place, row: &BookingRow, now: i64) -> Result<(), Error> {
    let key = format!("calendar-follow-up:{}", row.id);
    cancel_events(db, &key).await?;
    if row.status != "showed" {
        return Ok(());
    }
    let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let Some(follow) = cal.data.get("followUp").filter(|f| f.is_object()) else { return Ok(()) };
    if follow.get("messages").and_then(Value::as_array).is_none_or(Vec::is_empty) {
        return Ok(());
    }
    let at = iso_ms(now + num(follow.get("minutesAfter")) as i64 * MINUTE);
    schedule_event(db, &ScheduledEventInput { record_kind: Some(BOOKING_KIND.into()), record_id: Some(row.id.clone()), data: Some(Map::new()), now: Some(now), ..ScheduledEventInput::new(key, FOLLOW_UP_DUE, at) }).await
}

pub async fn keep_occurrence_follow_ups(db: &Db, place: &Place, row: &BookingRow, next: &BookingRow, now: i64) -> Result<Value, Error> {
    let was: HashMap<Option<String>, String> = occurrences_read(&row.occurrence_source(), None)?.into_iter().map(|o| (o.original_date, o.status)).collect();
    let mut notices: Value = if !next.notices.is_null() { next.notices.clone() } else { row.notices.clone() };
    let mut follow: Option<Value> = None;
    let mut read = false;
    for o in occurrences_read(&next.occurrence_source(), None)? {
        let Some(from) = was.get(&o.original_date) else { continue };
        let Some(date) = o.original_date.clone() else { continue };
        if *from == o.status {
            continue;
        }
        let key = format!("calendar-follow-up:{}:{date}", row.id);
        if from == "showed" {
            cancel_events(db, &key).await?;
            let list: Vec<Value> = notices.as_array().cloned().unwrap_or_default();
            notices = Value::Array(
                list.into_iter()
                    .map(|mut n| {
                        let first_date = n.get("items").and_then(Value::as_array).and_then(|i| i.first()).and_then(|i| i.get("date")).and_then(Value::as_str).map(str::to_owned);
                        if str_of(&n, "kind") == Some("follow-up") && str_of(&n, "status") == Some("queued") && first_date.as_deref() == Some(date.as_str()) {
                            set(&mut n, "status", json!("dropped"));
                        }
                        n
                    })
                    .collect(),
            );
        }
        if o.status != "showed" {
            continue;
        }
        if !read {
            follow = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?.data.get("followUp").filter(|f| !f.is_null()).cloned();
            read = true;
        }
        let Some(follow) = &follow else { continue };
        if follow.get("messages").and_then(Value::as_array).is_none_or(Vec::is_empty) {
            continue;
        }
        let due_at = iso_ms(now + num(follow.get("minutesAfter")) as i64 * MINUTE);
        let added = json!({ "kind": "follow-up", "items": [{ "date": date, "start": iso_ms(o.start), "previousStart": null }], "dueAt": due_at });
        notices = Value::Array(with_notices(&notices, vec![added], now));
        schedule_event(db, &ScheduledEventInput { record_kind: Some(BOOKING_KIND.into()), record_id: Some(row.id.clone()), data: Some(Map::new()), now: Some(now), ..ScheduledEventInput::new(key, FOLLOW_UP_DUE, due_at) }).await?;
    }
    Ok(notices)
}

fn form_fields_of(cal: &Value) -> Vec<FormField> {
    cal.get("form").and_then(|f| f.get("fields")).and_then(|f| serde_json::from_value(f.clone()).ok()).unwrap_or_default()
}

pub fn require_answers(ctx: &Ctx, cal: &Value, answers: &Value) -> Result<(), Error> {
    let empty = Map::new();
    let answers = answers.as_object().unwrap_or(&empty);
    if let Some(problem) = answer_problems(&form_fields_of(cal), answers, self_service(ctx)).into_iter().next() {
        return Err(invalid(format!("answers.{}", problem.key), problem.message).into());
    }
    Ok(())
}

pub fn payment_of(cal: &Value, lines: &[Value], pay: Option<&str>) -> Result<Value, Error> {
    let total = total_of(lines)?;
    let Some(payment) = cal.get("payment").filter(|p| p.is_object()) else { return Ok(no_payment()) };
    if total.is_null() || num(total.get("amountMicros")) <= 0.0 {
        return Ok(no_payment());
    }
    let deposit = if pay == Some("deposit") { payment.get("deposit").filter(|d| !d.is_null()) } else { None };
    let products: f64 = lines.iter().filter(|l| str_of(l, "kind") == Some("product")).map(|l| num(l.get("amount").and_then(|a| a.get("amountMicros")))).sum();
    let mut out = Map::new();
    out.insert("status".into(), json!("pending"));
    out.insert("paymentAccountId".into(), payment.get("paymentAccountId").cloned().unwrap_or(Value::Null));
    out.insert("paymentIds".into(), json!([]));
    out.insert("paid".into(), Value::Null);
    out.insert("due".into(), match deposit {
        Some(d) => money(num(d.get("amountMicros")) + products, str_of(d, "currency").unwrap_or("")),
        None => total.clone(),
    });
    out.insert("refunded".into(), Value::Null);
    if deposit.is_some() {
        if let Some(hours) = payment.get("chargeRestHoursBefore").filter(|h| !h.is_null()) {
            out.insert("restHoursBefore".into(), hours.clone());
        }
    }
    Ok(Value::Object(out))
}

pub fn given_address(cal: &Value, answers: Option<&Value>) -> Value {
    for field in form_fields_of(cal) {
        let answer = if field.kind == "address" { answers.and_then(|a| madops_base::shared::own::own(a.as_object(), &field.key)).cloned() } else { None };
        if let Some(answer) = answer {
            if address_answer(&answer).is_some() {
                return answer;
            }
        }
    }
    Value::Null
}

pub fn location_of(cal: &Value, asked: Option<&Value>) -> Result<Value, Error> {
    let offered: Vec<Value> = cal.get("locations").and_then(Value::as_array).cloned().unwrap_or_default();
    let with_provider = |out: &mut Map<String, Value>, place: Option<&Value>| {
        if let Some(provider) = place.and_then(|p| p.get("provider")) {
            out.insert("provider".into(), provider.clone());
        }
    };
    if let Some(asked) = asked {
        let kind = str_of(asked, "kind").unwrap_or("");
        let found = offered.iter().find(|l| str_of(l, "kind") == Some(kind));
        if !offered.is_empty() && found.is_none() {
            let kinds: Vec<&str> = offered.iter().map(|l| str_of(l, "kind").unwrap_or("")).collect();
            return Err(invalid("location.kind", format!("This Calendar meets by {}.", kinds.join(" or "))).into());
        }
        if kind == "phone" && asked.get("phone").is_none() {
            return Err(invalid("location.phone", "Give the number to call.").into());
        }
        let mut out = Map::new();
        out.insert("kind".into(), json!(kind));
        with_provider(&mut out, found);
        out.insert("videoUrl".into(), Value::Null);
        out.insert("phone".into(), asked.get("phone").cloned().unwrap_or(Value::Null));
        out.insert("address".into(), found.and_then(|f| f.get("address")).cloned().unwrap_or(Value::Null));
        return Ok(Value::Object(out));
    }
    let Some(first) = offered.first() else { return Ok(json!({ "kind": "none", "videoUrl": null, "phone": null, "address": null })) };
    let mut out = Map::new();
    out.insert("kind".into(), first.get("kind").cloned().unwrap_or(Value::Null));
    with_provider(&mut out, Some(first));
    out.insert("videoUrl".into(), Value::Null);
    out.insert("phone".into(), Value::Null);
    out.insert("address".into(), first.get("address").cloned().unwrap_or(Value::Null));
    Ok(Value::Object(out))
}

pub async fn use_link(ctx: &Ctx, db: &Db, place: &Place, link: &Obj, now: i64) -> Result<(), Error> {
    let locked = get_object(db, place, kinds::LINK, &link.id, LOCK).await?;
    if locked.data.get("usedAt").is_some_and(|v| !v.is_null()) {
        return Err(invalid("linkToken", "This link was used and no longer works.").into());
    }
    let mut data = locked.data.clone();
    set(&mut data, "usedAt", json!(iso_ms(now)));
    let saved = save_object(db, place, &locked, &data).await?;
    log_object(ctx, Some(&locked), &saved);
    Ok(())
}

pub async fn self_token(ctx: &Ctx, db: &Db) -> Result<Token, Error> {
    let mut bytes = [0u8; 24];
    rand::rng().fill(&mut bytes[..]);
    let value = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, bytes);
    if !is_visitor(ctx) {
        return Ok(Token { value, expires_at: None });
    }
    let database = database_now(db).await?;
    Ok(Token { value, expires_at: Some(ctx.now().min(database) + 29 * DAY) })
}

pub struct Product {
    pub price_id: String,
    pub line: Value,
}

pub async fn products_of(ctx: &Ctx, ids: &[String]) -> Result<Vec<Product>, Error> {
    let mut out = Vec::new();
    for (i, id) in ids.iter().enumerate() {
        if self_service(ctx) {
            return Err(invalid("productIds", "A booking page sells no products with a booking yet; staff add them when they book.").into());
        }
        let product = ctx.tools().call("payments.products.get", json!({ "id": id })).await?.into_result().map_err(pass_on)?;
        let name = str_of(&product, "name").unwrap_or("").to_owned();
        let price = product.get("prices").and_then(Value::as_array).and_then(|p| p.iter().find(|p| p.get("active") == Some(&Value::Bool(true)) && p.get("recurring") == Some(&Value::Null))).cloned();
        let Some(price) = price else { return Err(invalid(format!("productIds.{i}"), format!("{name} has no one-time price, so it cannot be sold with a booking.")).into()) };
        out.push(Product { price_id: str_of(&price, "id").unwrap_or("").to_owned(), line: json!({ "kind": "product", "name": name, "amount": price.get("amount") }) });
    }
    Ok(out)
}

fn booker_phone(typed: &str, country: Option<&str>, path: &str) -> Result<String, Error> {
    match normalise_phone(typed, country) {
        Some(phone) => Ok(phone),
        None => Err(invalid(path, format!("That doesn't look like a phone number. Check the digits, or write it with its country code, such as {}.", example_phone(country))).into()),
    }
}

pub async fn close_checkout(ctx: &Ctx, booking_id: &str, tool: &str) -> Result<(), Error> {
    ctx.tools().call(tool, json!({ "reference": { "kind": BOOKING_TOKEN, "id": booking_id } })).await?.into_result().map_err(pass_on)?;
    Ok(())
}

pub async fn start_checkout(ctx: &Ctx, row: &BookingRow, input: &Value, required: bool, total: Option<&Value>, products: &[Product]) -> Result<Value, Error> {
    let due = match row.payment.get("due").filter(|d| !d.is_null()) {
        Some(d) => d.clone(),
        None => total.cloned().unwrap_or_else(|| row.total.clone()),
    };
    let sold: f64 = products.iter().map(|p| num(p.line.get("amount").and_then(|a| a.get("amountMicros")))).sum();
    let own = if due.is_null() { None } else { Some(money(num(due.get("amountMicros")) - sold, str_of(&due, "currency").unwrap_or(""))) };
    let mut items: Vec<Value> = Vec::new();
    if let Some(own) = own.filter(|o| num(o.get("amountMicros")) > 0.0) {
        let name = row.lines.as_array().and_then(|l| l.first()).and_then(|l| l.get("name")).and_then(Value::as_str).unwrap_or("Appointment");
        items.push(json!({ "amount": own, "name": name, "reference": { "kind": BOOKING_TOKEN, "id": row.id }, "quantity": 1 }));
    }
    for p in products {
        items.push(json!({ "priceId": p.price_id, "quantity": 1 }));
    }
    let mut ask = Map::new();
    ask.insert("items".into(), Value::Array(items));
    if let Some(account) = row.payment.get("paymentAccountId").filter(|a| !a.is_null()) {
        ask.insert("paymentAccountId".into(), account.clone());
    }
    ask.insert("contactId".into(), json!(row.contact_id));
    if let Some(person) = input.get("person") {
        let mut customer = Map::new();
        customer.insert("firstName".into(), person.get("firstName").cloned().unwrap_or(Value::Null));
        for key in ["lastName", "email", "phone"] {
            if let Some(v) = person.get(key) {
                customer.insert(key.into(), v.clone());
            }
        }
        ask.insert("customer".into(), Value::Object(customer));
    }
    match ctx.tools().call("payments.checkouts.create", Value::Object(ask)).await?.into_result() {
        Err(error) => {
            if required || error.code == ErrorCode::ApprovalRequired {
                return Err(pass_on(error));
            }
            Ok(Value::Null)
        }
        Ok(checkout) => {
            let expires = match checkout.get("expiresAt").and_then(Value::as_str) {
                Some(e) => e.to_owned(),
                None => iso_ms(row.hold_expires_at.unwrap_or(ctx.now())),
            };
            Ok(json!({ "id": checkout.get("id"), "url": checkout.get("payUrl"), "expiresAt": expires }))
        }
    }
}

const ANSWERED_REMINDER_OCCURRENCES: usize = 10;

pub fn first_reminders(row: &BookingRow) -> Result<Value, Error> {
    if row.recurrence.is_none() {
        return Ok(row.reminders.clone());
    }
    let first: Vec<i64> = occurrences_of(&crate::availability::SeriesSource { start_at: row.start_at, end_at: row.end_at, recurrence: row.recurrence.as_ref(), exceptions: &row.exceptions }, None)?
        .into_iter()
        .take(ANSWERED_REMINDER_OCCURRENCES)
        .map(|o| o.start)
        .collect();
    Ok(Value::Array(
        row.reminder_list()
            .into_iter()
            .filter(|r| {
                let due = r.get("dueAt").and_then(Value::as_str).and_then(madops_base::js::date_parse).unwrap_or(0);
                first.contains(&(due + num(r.get("offsetMinutes")) as i64 * MINUTE))
            })
            .collect(),
    ))
}

pub fn series_cut_rule(rule: &Value, from: &str) -> Value {
    let mut next = rule.as_object().cloned().unwrap_or_default();
    let text_rule = str_of(rule, "rule").unwrap_or("").split(';').filter(|part| !part.starts_with("COUNT=") && !part.starts_with("UNTIL=")).collect::<Vec<_>>().join(";");
    next.insert("rule".into(), json!(text_rule));
    next.shift_remove("count");
    next.insert("until".into(), json!(add_days(from, -1)));
    let except: Vec<Value> = rule.get("exceptDates").and_then(Value::as_array).into_iter().flatten().filter(|d| d.as_str().is_some_and(|d| d < from)).cloned().collect();
    next.insert("exceptDates".into(), Value::Array(except));
    let segments: Vec<Value> = rule.get("segments").and_then(Value::as_array).into_iter().flatten().filter(|s| s.get("from").and_then(Value::as_str).is_some_and(|f| f < from)).cloned().collect();
    if segments.is_empty() {
        next.shift_remove("segments");
    } else {
        next.insert("segments".into(), Value::Array(segments));
    }
    Value::Object(next)
}

pub fn series_cut_before(row: &BookingRow, rule: &Value, from: &str) -> Result<BookingRow, Error> {
    let next_rule = series_cut_rule(rule, from);
    let exceptions: Vec<Value> = row.exceptions_raw.as_array().into_iter().flatten().filter(|e| e.get("originalDate").and_then(Value::as_str).is_some_and(|d| d < from)).cloned().collect();
    let mut out = row.clone();
    out.set_recurrence(next_rule);
    out.set_exceptions(Value::Array(exceptions));
    let parsed = out.recurrence.clone().ok_or_else(|| Error::other("a series lost its rule"))?;
    let occurrences = series_occurrences(&parsed, &out.exceptions)?;
    let span = crate::booking::series_span(&occurrences, row.start_at, row.end_at);
    out.start_at = span.start_at;
    out.end_at = span.end_at;
    out.series_end_at = span.series_end_at;
    Ok(out)
}

pub enum RefundDueCause {
    Contact(f64),
    PaidAfterCancel(String),
    Erased,
}

pub fn refund_due(ctx: &Ctx, row: &BookingRow, cal: &Value, cause: &RefundDueCause) {
    let name = str_of(cal, "name").unwrap_or("");
    let payment_id: Option<String> = match cause {
        RefundDueCause::PaidAfterCancel(id) => Some(id.clone()),
        _ => row.payment.get("paymentIds").and_then(Value::as_array).and_then(|a| a.first()).and_then(Value::as_str).map(str::to_owned),
    };
    let (title, detail) = match cause {
        RefundDueCause::PaidAfterCancel(_) => (format!("{name} was paid after it was cancelled"), "Nothing was refunded".to_owned()),
        RefundDueCause::Erased => (format!("{name} was cancelled when its Contact was erased"), "It was paid, and nothing was refunded".to_owned()),
        RefundDueCause::Contact(hours) => (
            format!("A refund is due: {name} was cancelled by its Contact"),
            format!("It was cancelled more than {} hours ahead, which the Calendar refunds in full", madops_base::json::js_number(*hours)),
        ),
    };
    let data = json!({
        "bookingId": row.id,
        "attention": {
            "key": format!("booking-refund-due:{}", row.id),
            "kind": "refund-due",
            "title": title,
            "detail": detail,
            "about": { "kind": "booking", "id": row.id },
            "fix": {
                "label": "Refund the payment",
                "tool": if payment_id.is_none() { Value::Null } else { json!("payments.refunds.create") },
                "input": match &payment_id { None => Value::Null, Some(id) => json!({ "paymentId": id }) },
                "url": null,
            },
            "deadline": null,
            "right": { "module": "payments", "action": "refund" },
        },
    });
    raise(ctx, "calendars.booking.refund-due", &row.id, data);
}

pub fn raise(ctx: &Ctx, kind: &str, booking_id: &str, data: Value) {
    let mut event = BusinessEventInput::new(kind, json_object(&data));
    event.record_kind = Some(BOOKING_KIND.into());
    event.record_id = Some(booking_id.to_owned());
    ctx.activity.event(event);
}

pub async fn refund_if_due(ctx: &Ctx, db: &Db, place: &Place, row: &BookingRow) -> Result<(Value, bool), Error> {
    let status = str_of(&row.payment, "status").unwrap_or("");
    if status != "paid" && status != "part-paid" {
        return Ok((row.payment.clone(), false));
    }
    let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let Some(hours) = cal.data.get("payment").and_then(|p| p.get("refundFullHoursBefore")).and_then(Value::as_f64) else { return Ok((row.payment.clone(), false)) };
    if ((row.start_at - ctx.now()) as f64) < hours * 3_600_000.0 {
        return Ok((row.payment.clone(), false));
    }
    if is_visitor(ctx) {
        refund_due(ctx, row, &cal.data, &RefundDueCause::Contact(hours));
        return Ok((row.payment.clone(), false));
    }
    for (i, payment_id) in strings_of(row.payment.get("paymentIds")).iter().enumerate() {
        let result = ctx
            .tools()
            .call_with("payments.refunds.create", json!({ "paymentId": payment_id, "reason": "The appointment was cancelled." }), madops_base::context::NestedCallOptions { key: Some(format!("refund-{i}")), ..Default::default() })
            .await?;
        if let Err(error) = result.into_result() {
            raise(ctx, "calendars.booking.refund-failed", &row.id, json!({ "bookingId": row.id, "paymentId": payment_id, "error": error.message }));
            return Ok((row.payment.clone(), false));
        }
    }
    let mut out = row.payment.clone();
    set(&mut out, "status", json!("refunded"));
    match row.payment.get("paid") {
        Some(paid) => set(&mut out, "refunded", paid.clone()),
        None => {
            if let Value::Object(map) = &mut out {
                map.shift_remove("refunded");
            }
        }
    }
    Ok((out, true))
}

pub struct Moved<'a> {
    pub date: Option<&'a str>,
    pub start: i64,
    pub end: i64,
    pub previous_start: i64,
}

async fn notify_of(ctx: &Ctx, cal: &Value, booking_zone: &str, user_ids: &[String], title: String, words: impl Fn(&str, Clock) -> String, record_id: &str) -> Result<Value, Error> {
    let zone = calendar_zone(cal, booking_zone);
    let own = user_time_zones(db_of(ctx)?, &ctx.tenant.account_id, user_ids).await?;
    let mut by_user = Map::new();
    for user in user_ids {
        if let Some(theirs) = own.get(user).filter(|z| **z != zone) {
            by_user.insert(user.clone(), json!({ "body": words(theirs, Clock::H12), "body24h": words(theirs, Clock::H24) }));
        }
    }
    let mut out = json!({ "userIds": user_ids, "kind": "booking.new", "title": title, "body": words(&zone, Clock::H12), "body24h": words(&zone, Clock::H24), "recordId": record_id });
    if !by_user.is_empty() {
        set(&mut out, "byUser", Value::Object(by_user));
    }
    Ok(out)
}

fn notify_staff(cal: &Value) -> bool {
    cal.get("notifyStaff").is_some_and(madops_base::js::truthy)
}

pub async fn moved_event(ctx: &Ctx, row: &BookingRow, saved: &BookingRow, cal: &Value, t: &Moved<'_>, proven_by: Option<&str>, notify: usize) -> Result<(), Error> {
    let mut data = Map::new();
    data.insert("bookingId".into(), json!(row.id));
    data.insert("calendarId".into(), json!(row.calendar_id));
    data.insert("contactId".into(), json!(row.contact_id));
    data.insert("start".into(), json!(iso_ms(t.start)));
    data.insert("end".into(), json!(iso_ms(t.end)));
    data.insert("previousStart".into(), json!(iso_ms(t.previous_start)));
    data.insert("occurrenceDate".into(), json!(t.date));
    if let Some(p) = proven_by {
        data.insert("provenBy".into(), json!(p));
    }
    if notify > 0 && notify_staff(cal) && !saved.user_ids.is_empty() {
        let name = str_of(cal, "name").unwrap_or("");
        let title = if notify > 1 { format!("Appointments moved: {name}") } else { format!("Appointment moved: {name}") };
        let words = |zone: &str, clock: Clock| {
            let when = spoken_clock(t.start, zone, true, clock);
            if notify > 1 { format!("{notify} appointments, from {when}") } else { format!("Now {when}") }
        };
        data.insert("notify".into(), notify_of(ctx, cal, &saved.time_zone, &saved.user_ids, title, words, &row.id).await?);
    }
    raise(ctx, "calendars.booking.rescheduled", &row.id, Value::Object(data));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn cancelled_event(ctx: &Ctx, row: &BookingRow, cal: &Value, date: Option<&str>, start: i64, reason: Option<&str>, proven_by: Option<&str>, notify: usize) -> Result<(), Error> {
    let mut data = Map::new();
    data.insert("bookingId".into(), json!(row.id));
    data.insert("calendarId".into(), json!(row.calendar_id));
    data.insert("contactId".into(), json!(row.contact_id));
    data.insert("occurrenceDate".into(), json!(date));
    data.insert("start".into(), json!(iso_ms(start)));
    data.insert("reason".into(), json!(reason));
    if let Some(p) = proven_by {
        data.insert("provenBy".into(), json!(p));
    }
    if notify > 0 && notify_staff(cal) && !row.user_ids.is_empty() {
        let name = str_of(cal, "name").unwrap_or("");
        let title = if notify > 1 { format!("Appointments cancelled: {name}") } else { format!("Appointment cancelled: {name}") };
        let words = |zone: &str, clock: Clock| {
            let when = spoken_clock(start, zone, true, clock);
            if notify > 1 { format!("{notify} appointments, from {when}") } else { format!("It was {when}") }
        };
        data.insert("notify".into(), notify_of(ctx, cal, &row.time_zone, &row.user_ids, title, words, &row.id).await?);
    }
    raise(ctx, "calendars.booking.cancelled", &row.id, Value::Object(data));
    Ok(())
}

pub async fn lock_visit(db: &Db, place: &Place, id: &str) -> Result<(), Error> {
    let found = rows(
        db,
        "SELECT v.id FROM bookings b JOIN bookings v ON v.sub_account_id = b.sub_account_id AND v.account_id = b.account_id AND v.visit_id = b.visit_id
      WHERE b.sub_account_id = $1 AND b.account_id = $2 AND b.id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    if found.len() > 1 {
        lock_records(db, place, &found.iter().map(|r| r.string("id")).collect::<Vec<_>>()).await?;
    }
    Ok(())
}

pub async fn visit_rows(db: &Db, place: &Place, row: &BookingRow) -> Result<Option<Vec<BookingRow>>, Error> {
    let Some(visit) = &row.visit_id else { return Ok(None) };
    if row.recurrence.is_some() {
        return Ok(None);
    }
    let on = rows(
        db,
        &format!("SELECT {BOOKING_COLUMNS} FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND visit_id = $3 AND status NOT IN ('cancelled', 'showed', 'no-show') ORDER BY start_at, id"),
        &[text(&place.sub_account_id), text(&place.account_id), text(visit)],
    )
    .await?;
    if on.is_empty() || (on.len() == 1 && on[0].string("id") == row.id) {
        return Ok(None);
    }
    Ok(Some(on.iter().map(|r| if r.string("id") == row.id { row.clone() } else { BookingRow::from_row(r) }).collect()))
}

pub fn visit_anchor<'a>(row: &'a BookingRow, visit: &'a [BookingRow]) -> &'a BookingRow {
    visit.iter().find(|r| r.id == row.id).or(visit.first()).unwrap_or(row)
}

pub fn at_place(row: &BookingRow) -> String {
    let address = row.location.get("address").and_then(Value::as_str).filter(|a| !a.is_empty());
    match (str_of(&row.location, "kind"), address) {
        (Some("address"), Some(address)) => format!(", at {address}"),
        _ => String::new(),
    }
}

pub async fn notification_names(ctx: Ctx, place: Place, ids: Vec<String>) -> Result<BTreeMap<String, String>, Error> {
    let mut names = BTreeMap::new();
    if !madops_base::record::may_do(&ctx, &place, "contacts", RoleAction::View).await? {
        return Ok(names);
    }
    let db = db_of(&ctx)?;
    let found = rows(
        db,
        "SELECT id, contact_id, booked_as FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY($3::uuid[])",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&ids)],
    )
    .await?;
    let contacts: Vec<_> = found.iter().map(|r| r.string("contact_id")).collect();
    let seen = assignment_visibility(&ctx, db, &place, &contacts).await?;
    let hidden = hidden_keys(&[], &ctx.visibility);
    let fields: Vec<String> = ["firstName", "lastName"].into_iter().filter(|key| !hidden.contains(*key)).map(str::to_owned).collect();
    if fields.is_empty() {
        return Ok(names);
    }
    let visible: Vec<_> = contacts.into_iter().filter(|id| seen.get(id) == Some(&true)).collect();
    let values = standard_values(db, &place, "contact", &visible, &fields, false).await?;
    for row in found {
        let contact = row.string("contact_id");
        if seen.get(&contact) != Some(&true) {
            continue;
        }
        let booked = row.value("booked_as");
        if let Some(source) = booked.as_object().or_else(|| values.get(&contact)) {
            let shown = fields.iter().filter_map(|k| source.get(k).map(|v| (k.clone(), v.clone()))).collect();
            names.insert(row.string("id"), contact_display_name(&Value::Object(shown)));
        }
    }
    Ok(names)
}

async fn created(ctx: &Ctx, row: &BookingRow, cal: &Value, on_menu: bool) -> Result<(), Error> {
    let item_kind = if cal.get("rental").is_some_and(madops_base::js::truthy) {
        "rental"
    } else if on_menu {
        "service"
    } else {
        "appointment"
    };
    let confirmations: Vec<Value> = cal
        .get("confirmations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|c| json!({ "channel": c.get("channel"), "channelAccountId": c.get("channelAccountId").cloned().unwrap_or(Value::Null), "subject": c.get("subject").cloned().unwrap_or(Value::Null) }))
        .collect();
    let mut data = Map::new();
    data.insert("bookingId".into(), json!(row.id));
    data.insert("calendarId".into(), json!(row.calendar_id));
    data.insert("contactId".into(), json!(row.contact_id));
    data.insert("userIds".into(), json!(row.user_ids));
    data.insert("start".into(), json!(iso_ms(row.start_at)));
    data.insert("end".into(), json!(iso_ms(row.end_at)));
    data.insert("itemKind".into(), json!(item_kind));
    data.insert("status".into(), json!(row.status));
    data.insert("notifyStaff".into(), cal.get("notifyStaff").cloned().unwrap_or(Value::Null));
    data.insert("confirmations".into(), Value::Array(confirmations));
    if notify_staff(cal) && !row.user_ids.is_empty() {
        let name = str_of(cal, "name").unwrap_or("");
        let place = at_place(row);
        let words = |zone: &str, clock: Clock| format!("{}{place}", spoken_clock(row.start_at, zone, true, clock));
        let notify = notify_of(ctx, cal, &row.time_zone, &row.user_ids, format!("New appointment: {name}"), words, &row.id).await?;
        data.insert("notify".into(), notify);
    }
    raise(ctx, "calendars.booking.created", &row.id, Value::Object(data));
    Ok(())
}

fn on_menu(menu: Option<&Obj>, calendar_id: &str) -> bool {
    menu.is_some_and(|m| {
        m.data.get("categories").and_then(Value::as_array).into_iter().flatten().any(|c| c.get("services").and_then(Value::as_array).into_iter().flatten().any(|s| str_of(s, "calendarId") == Some(calendar_id)))
    })
}

fn menu_services(menu: Option<&Obj>) -> Vec<Value> {
    menu.map(|m| m.data.get("categories").and_then(Value::as_array).into_iter().flatten().flat_map(|c| c.get("services").and_then(Value::as_array).cloned().unwrap_or_default()).collect()).unwrap_or_default()
}

fn extra_minutes(add_ons: &[Value]) -> i64 {
    add_ons.iter().map(|a| num(a.get("extraMinutes")) as i64).sum()
}

async fn slots_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = ctx.now();
    let calendar_id = str_of(&input, "calendarId").unwrap_or("").to_owned();
    let link = match str_of(&input, "linkToken") {
        None => None,
        Some(token) => Some(usable_link(db, &place, token, &calendar_id, now, |message| ToolError::new(ErrorCode::NotFound, message).into()).await?),
    };
    let cal = bookable_calendar(&ctx, db, &place, &calendar_id, false, link.is_some()).await?;
    let cal_zone = cal.str("timeZone").unwrap_or("").to_owned();
    let fixed = cal.data.get("fixedTimeZone").is_some_and(madops_base::js::truthy);
    let zone = if fixed { cal_zone.clone() } else { str_of(&input, "timeZone").map(str::to_owned).unwrap_or(cal_zone.clone()) };
    let from_date = str_of(&input, "from").unwrap_or("");
    let to_date = str_of(&input, "to").unwrap_or("");
    if madops_base::json::js_cmp(to_date, from_date) == std::cmp::Ordering::Less {
        return Err(invalid("to", "The range ends before it starts.").into());
    }
    if days_between(from_date, to_date) > MAX_SLOT_DAYS {
        return Err(invalid("to", format!("List at most {MAX_SLOT_DAYS} days at a time.")).into());
    }
    let from = resolve_local(from_date, "00:00", &zone, None).at;
    let to = resolve_local(&add_days(to_date, 1), "00:00", &zone, None).at;
    let add_on_ids = strings_of(input.get("addOnIds"));
    let service_ids = strings_of(input.get("serviceIds"));
    let service_add_ons: Vec<Value> = input.get("serviceAddOns").and_then(Value::as_array).cloned().unwrap_or_default();
    let menu = if !add_on_ids.is_empty() || !service_ids.is_empty() || !service_add_ons.is_empty() { menu_of(db, &place).await? } else { None };
    let services: Vec<String> = service_ids.into_iter().filter(|id| *id != cal.id).collect();
    let own = add_ons_of(&cal.data, &cal.id, menu.as_ref());
    let all_services = menu_services(menu.as_ref());
    let mut later_add_ons: Vec<(String, i64)> = Vec::new();
    let mut add_later = |id: &str, minutes: i64| match later_add_ons.iter_mut().find(|(k, _)| k == id) {
        Some((_, n)) => *n += minutes,
        None => later_add_ons.push((id.to_owned(), minutes)),
    };
    let mut own_ids: Vec<Value> = Vec::new();
    for (i, entry) in service_add_ons.iter().enumerate() {
        let entry_calendar = str_of(entry, "calendarId").unwrap_or("");
        let entry_ids: Vec<Value> = entry.get("addOnIds").and_then(Value::as_array).cloned().unwrap_or_default();
        if entry_calendar == cal.id {
            pick_add_ons(&own, &entry_ids, &format!("serviceAddOns.{i}.addOnIds"))?;
            own_ids.extend(entry_ids);
            continue;
        }
        if !services.iter().any(|s| s == entry_calendar) {
            return Err(invalid(format!("serviceAddOns.{i}.calendarId"), "That service is not part of this visit: name it in serviceIds too.").into());
        }
        let theirs: Vec<Value> = all_services.iter().find(|s| str_of(s, "calendarId") == Some(entry_calendar)).and_then(|s| s.get("addOns")).and_then(Value::as_array).cloned().unwrap_or_default();
        let picked = pick_add_ons(&theirs, &entry_ids, &format!("serviceAddOns.{i}.addOnIds"))?;
        add_later(entry_calendar, extra_minutes(&picked));
    }
    for add_on_id in &add_on_ids {
        let later = if own.iter().any(|a| str_of(a, "id") == Some(add_on_id)) {
            None
        } else {
            services.iter().find(|id| {
                all_services.iter().any(|s| str_of(s, "calendarId") == Some(id.as_str()) && s.get("addOns").and_then(Value::as_array).into_iter().flatten().any(|a| str_of(a, "id") == Some(add_on_id)))
            })
        };
        match later {
            None => own_ids.push(json!(add_on_id)),
            Some(later) => {
                let minutes = all_services
                    .iter()
                    .find(|s| str_of(s, "calendarId") == Some(later.as_str()))
                    .and_then(|s| s.get("addOns").and_then(Value::as_array).and_then(|a| a.iter().find(|a| str_of(a, "id") == Some(add_on_id))))
                    .map_or(0, |a| num(a.get("extraMinutes")) as i64);
                add_later(later, minutes);
            }
        }
    }
    let extra = extra_minutes(&pick_add_ons(&own, &own_ids, "addOnIds")?);
    let minutes = input.get("durationMinutes").and_then(Value::as_f64).map_or(num(cal.data.get("durationMinutes")) as i64, |m| m as i64) + extra;
    let user_id = str_of(&input, "userId");
    if let Some(user_id) = user_id {
        if !strings_of(cal.data.get("assignment").and_then(|a| a.get("userIds"))).iter().any(|u| u == user_id) {
            return Err(invalid("userId", "That User does not take bookings on this Calendar.").into());
        }
    }
    let setting = setting_of(&ctx, db, &place, &cal.id, &cal.data, from, to + minutes * MINUTE, now, &[]).await?;
    let teams = teams_of(&cal.data, user_id, None);
    let seats = input.get("seats").and_then(Value::as_f64).map_or(1, |s| s as i64);
    let mut found = slots(&setting, &teams, from, to, minutes, seats)?;
    let mut offset = 0;
    for id in &services {
        let next = bookable_calendar(&ctx, db, &place, id, false, false).await?;
        let (Some(first), Some(last)) = (found.first().cloned(), found.last().cloned()) else { continue };
        let next_minutes = num(next.data.get("durationMinutes")) as i64 + later_add_ons.iter().find(|(k, _)| k == id).map_or(0, |(_, n)| *n);
        let end = last.end + offset + next_minutes * MINUTE;
        let next_setting = setting_of(&ctx, db, &place, &next.id, &next.data, first.end + offset, end, now, &[]).await?;
        let starts: Vec<i64> = found.iter().map(|slot| slot.end + offset).collect();
        let free = available_starts(&next_setting, &teams_of(&next.data, None, None), &starts, next_minutes, 1)?;
        found.retain(|slot| free.contains(&(slot.end + offset)));
        offset += next_minutes * MINUTE;
    }
    Ok(json!({
        "timeZone": zone,
        "slots": found.iter().map(|slot| slot_out(&cal.data, slot, &zone)).collect::<Vec<_>>(),
        "narrowedBy": narrowed_out(&narrowed_by(&setting, &teams, from, to)),
    }))
}

struct When<'a> {
    start: i64,
    path: &'static str,
    zone: String,
    contact_id: String,
    first_name: String,
    recipient_zone: Option<String>,
    reading_zone: String,
    now: i64,
    link: Option<&'a Obj>,
    products: &'a [Product],
}

async fn create(raw: Value, ctx: Ctx) -> Result<Value, Error> {
    let out = booking_create(raw, ctx.clone()).await?;
    Ok(visitor_answer(&ctx, out))
}

async fn booking_create(raw: Value, ctx: Ctx) -> Result<Value, Error> {
    let origin = crate::tools::common::booking_origin(&ctx).await?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let person_phone = raw.get("person").and_then(|p| p.get("phone")).and_then(Value::as_str).map(str::to_owned);
    let location_phone = raw.get("location").and_then(|l| l.get("phone")).and_then(Value::as_str).map(str::to_owned);
    let country = if person_phone.is_none() && location_phone.is_none() { None } else { Some(phone_country(db, &place).await?) };
    let mut input = raw.clone();
    if let Some(phone) = &person_phone {
        let normal = booker_phone(phone, country.as_deref(), "person.phone")?;
        if let Some(person) = input.get_mut("person") {
            set(person, "phone", json!(normal));
        }
    }
    if let Some(phone) = &location_phone {
        let normal = booker_phone(phone, country.as_deref(), "location.phone")?;
        if let Some(location) = input.get_mut("location") {
            set(location, "phone", json!(normal));
        }
    }
    let now = ctx.now();
    let visitor = is_visitor(&ctx);
    if visitor && (raw.get("recurrence").is_some() || raw.get("exceptDates").is_some()) {
        return Err(invalid(if raw.get("recurrence").is_some() { "recurrence" } else { "exceptDates" }, "A booking page books one appointment at a time, not a repeating one.").into());
    }
    let self_serve = self_service(&ctx);
    let calendar_id = str_of(&input, "calendarId").unwrap_or("").to_owned();
    let link = match str_of(&input, "linkToken") {
        None => None,
        Some(token) => Some(usable_link(db, &place, token, &calendar_id, now, |message| invalid("linkToken", message).into()).await?),
    };
    let cal = bookable_calendar(&ctx, db, &place, &calendar_id, true, link.is_some()).await?;
    let zone = str_of(&input, "timeZone").map(str::to_owned).unwrap_or_else(|| cal.str("timeZone").unwrap_or("").to_owned());
    let start_at = start_of(&input, &zone)?;
    let (start, path) = (start_at.at, start_at.path);

    let answers = input.get("answers").cloned().unwrap_or_else(|| json!({}));
    require_answers(&ctx, &cal.data, &answers)?;
    let opportunity_id = str_of(&input, "opportunityId").map(str::to_owned);
    if let Some(o) = &opportunity_id {
        opportunity_for(&ctx, db, &place, o, None, false).await?;
    }
    let products = products_of(&ctx, &strings_of(input.get("productIds"))).await?;
    if let Some(r) = input.get("recurrence") {
        let rule = Rule {
            rule: str_of(r, "rule").unwrap_or("").to_owned(),
            time_zone: str_of(r, "timeZone").unwrap_or("").to_owned(),
            starts_on: str_of(r, "startsOn").unwrap_or("").to_owned(),
            starts_at: str_of(r, "startsAt").map(str::to_owned),
            count: r.get("count").and_then(Value::as_f64),
            until: str_of(r, "until").map(str::to_owned),
        };
        if let Some(problem) = rule_problem(&rule) {
            return Err(invalid("recurrence.rule", problem).into());
        }
    }
    let asked_guests: Vec<Value> = input.get("guests").and_then(Value::as_array).cloned().unwrap_or_default();
    if self_serve && !asked_guests.is_empty() && cal.data.get("allowGuests") == Some(&Value::Bool(false)) {
        return Err(invalid("guests", "This Calendar takes no guests.").into());
    }
    let service_list: Vec<Value> = input.get("services").and_then(Value::as_array).cloned().unwrap_or_default();
    if !service_list.is_empty() && !asked_guests.is_empty() {
        return Err(invalid("guests", "A visit of several services takes no guests.").into());
    }
    let booker = link.as_ref().and_then(|l| l.str("contactId")).filter(|c| !c.is_empty()).map(str::to_owned).or_else(|| str_of(&input, "contactId").map(str::to_owned));
    let typed_email = input.get("person").and_then(|p| p.get("email")).and_then(Value::as_str);
    let guests = guests_besides_booker(&ctx, booker.as_deref(), typed_email, &asked_guests).await?;
    let sender = guest_sender(&ctx);
    if !matches!(sender, Sender::Null) && guests.len() > 10 {
        return Err(invalid("guests", "Name at most 10 guests.").into());
    }
    if !matches!(sender, Sender::Null) && !guests.is_empty() {
        let emails: Vec<String> = guests.iter().map(|g| str_of(g, "email").unwrap_or("").to_owned()).collect();
        let given = match sender {
            Sender::Given(s) => Some(Some(s)),
            _ => None,
        };
        if let Some(over) = count_visitor_sends(&ctx, &emails, given).await? {
            return Err(over.into());
        }
    }
    let asked_seats = num(input.get("seats")) as i64;
    let seats = if num(cal.data.get("seats")) > 1.0 { asked_seats.max(1 + guests.len() as i64) } else { asked_seats };

    let menu = menu_of(db, &place).await?;
    let add_ons = pick_add_ons(&add_ons_of(&cal.data, &cal.id, menu.as_ref()), input.get("addOnIds").and_then(Value::as_array).map_or(&[][..], Vec::as_slice), "addOnIds")?;
    let rental = cal.data.get("rental").is_some_and(madops_base::js::truthy);
    let end = if input.get("end").is_some() || input.get("endLocal").is_some() {
        if !rental {
            return Err(invalid("end", "Only a rental ends when the booker says; give a duration instead.").into());
        }
        let end = match str_of(&input, "end") {
            Some(e) => madops_base::js::date_parse(e).unwrap_or(i64::MIN),
            None => {
                let local = input.get("endLocal").cloned().unwrap_or(Value::Null);
                resolve_local(str_of(&local, "date").unwrap_or(""), str_of(&local, "time").unwrap_or(""), &zone, None).at
            }
        };
        if end <= start {
            return Err(invalid(if input.get("end").is_some() { "end" } else { "endLocal" }, "The rental ends before it starts.").into());
        }
        end
    } else {
        let minutes = input.get("durationMinutes").and_then(Value::as_f64).map_or(num(cal.data.get("durationMinutes")) as i64, |m| m as i64);
        let durations: Vec<i64> = durations_of(&cal.data).iter().filter_map(Value::as_f64).map(|d| d as i64).collect();
        if self_serve && !rental && !durations.contains(&minutes) {
            return Err(invalid("durationMinutes", format!("Pick one of {} minutes.", durations.iter().map(i64::to_string).collect::<Vec<_>>().join(", "))).into());
        }
        start + (minutes + extra_minutes(&add_ons)) * MINUTE
    };
    let mut lines: Vec<Value> = Vec::new();
    if rental {
        lines.extend(rental_lines(&cal.data, start, end, &zone));
    } else if let Some(product) = cal.data.get("product").filter(|p| madops_base::js::truthy(p)) {
        let price = product.get("price").cloned().unwrap_or(Value::Null);
        lines.push(json!({ "kind": "service", "name": product.get("name"), "amount": money(num(price.get("amountMicros")) * seats as f64, str_of(&price, "currency").unwrap_or("")) }));
    } else if let Some(price) = cal.data.get("payment").and_then(|p| p.get("price")).filter(|p| madops_base::js::truthy(p)) {
        lines.push(json!({ "kind": "service", "name": cal.data.get("name"), "amount": money(num(price.get("amountMicros")) * seats as f64, str_of(price, "currency").unwrap_or("")) }));
    }
    for a in &add_ons {
        lines.push(json!({ "kind": "add-on", "name": a.get("name"), "amount": a.get("price") }));
    }
    for p in &products {
        lines.push(p.line.clone());
    }
    let total = total_of(&lines)?;

    let contact_id: String;
    let mut first_name = input.get("person").and_then(|p| p.get("firstName")).and_then(Value::as_str).unwrap_or("").to_owned();
    if let Some(link_contact) = link.as_ref().and_then(|l| l.str("contactId")).filter(|c| !c.is_empty()) {
        contact_id = link_contact.to_owned();
        let postal = if visitor { postal_address_of(&given_address(&cal.data, input.get("answers"))) } else { None };
        if let Some(postal) = postal {
            let city = postal.city.clone();
            ctx.tools().call("contacts.upsert", json!({ "contactId": contact_id, "address": postal, "city": city, "fillBlankName": true })).await?;
        }
        take_booked(db, &place, &contact_id, opportunity_id.as_deref()).await?;
        let record = find_records(db, &place, std::slice::from_ref(&contact_id), false).await?.get(&contact_id).cloned();
        if record.is_none_or(|r| r.kind != "contact" || r.deleted_at.is_some()) {
            return Err(not_found().into());
        }
    } else if let Some(given) = str_of(&input, "contactId") {
        take_booked(db, &place, given, opportunity_id.as_deref()).await?;
        let record = visible_record(&ctx, &place, given, VisibleOptions { lock: false, trash: false }).await?;
        if record.kind != "contact" {
            return Err(not_found().into());
        }
        contact_id = record.id;
    } else if let Some(person) = input.get("person").cloned() {
        if let Some(named) = &opportunity_id {
            let values = standard_values(db, &place, OPPORTUNITY_KIND, std::slice::from_ref(named), &["contactId".to_owned()], false).await?;
            if let Some(expected) = values.get(named).and_then(|v| v.get("contactId")).and_then(Value::as_str) {
                if owner_partners_of(db, &place, &[expected.to_owned()]).await?.contains(named.as_str()) {
                    lock_records(db, &place, &[expected.to_owned(), named.clone()]).await?;
                }
            }
        }
        let postal = if visitor { postal_address_of(&given_address(&cal.data, input.get("answers"))) } else { None };
        let mut ask = Map::new();
        ask.insert("firstName".into(), person.get("firstName").cloned().unwrap_or(Value::Null));
        for key in ["lastName", "email", "phone"] {
            if let Some(v) = person.get(key) {
                ask.insert(key.into(), v.clone());
            }
        }
        if let Some(postal) = &postal {
            ask.insert("address".into(), serde_json::to_value(postal).unwrap_or(Value::Null));
            ask.insert("city".into(), json!(postal.city));
        }
        if visitor {
            let source = format!("Booking page: {}", cal.str("name").unwrap_or(""));
            ask.insert("source".into(), json!(madops_base::shared::js::slice(&source, 0, Some(200))));
        }
        ask.insert("fillBlankName".into(), json!(true));
        let upsert = ctx.tools().call("contacts.upsert", Value::Object(ask)).await?.into_result().map_err(pass_on)?;
        contact_id = upsert.get("contact").and_then(|c| c.get("id")).and_then(Value::as_str).unwrap_or("").to_owned();
        take_booked(db, &place, &contact_id, opportunity_id.as_deref()).await?;
        let record = find_records(db, &place, std::slice::from_ref(&contact_id), false).await?.get(&contact_id).cloned();
        if record.is_none_or(|r| r.kind != "contact" || r.deleted_at.is_some()) {
            return Err(not_found().into());
        }
    } else {
        return Err(invalid("contactId", "Name the Contact to book, or the person booking.").into());
    }
    if let Some(o) = &opportunity_id {
        opportunity_for(&ctx, db, &place, o, Some(&contact_id), true).await?;
    }
    if let Some(consent) = cal.data.get("form").and_then(|f| f.get("consent")).filter(|c| madops_base::js::truthy(c)) {
        if input.get("consent") == Some(&Value::Bool(true)) {
            let page = page_link(cal.slug.as_deref().unwrap_or(""));
            let person = input.get("person");
            let phone = person.and_then(|p| p.get("phone"));
            let email = person.and_then(|p| p.get("email"));
            let typed = match (phone, email) {
                (Some(phone), _) => Some(json!({ "phone": phone })),
                (None, Some(email)) => Some(json!({ "email": email })),
                _ => None,
            };
            let channel = if phone.is_some() { "sms" } else { "email" };
            if !(visitor && typed.is_none()) {
                let ask = match (visitor, typed) {
                    (true, Some(typed)) => json!({ "kind": "consent", "destination": typed, "channel": channel, "purpose": consent.get("purpose"), "source": "web-form", "wording": consent.get("wording"), "evidence": { "pageUrl": page } }),
                    _ => json!({ "contactId": contact_id, "kind": "consent", "channel": channel, "purpose": consent.get("purpose"), "source": format!("booking page {page} ({})", cal.id), "wording": consent.get("wording") }),
                };
                ctx.tools().call("consent.record", ask).await?.into_result().map_err(pass_on)?;
            }
        }
    }
    let mut recipient_zone: Option<String> = None;
    let mut reading_zone = zone.clone();
    if cal.data.get("reminders").and_then(Value::as_array).is_some_and(|r| !r.is_empty()) {
        let phone = input.get("person").and_then(|p| p.get("phone")).and_then(Value::as_str);
        let who = recipient_of(&ctx, &contact_id, Some(&first_name), phone).await?;
        first_name = who.first_name;
        recipient_zone = who.zone;
        reading_zone = zone_for_contact(db, &place, &json!(booked_from(&ctx, str_of(&input, "source"))), &zone, &contact_id, &cal.data, now).await?;
    }

    let pool_ids = strings_of(cal.data.get("assignment").and_then(|a| a.get("userIds")));
    let user_id = str_of(&input, "userId");
    if let Some(user_id) = user_id {
        let picks = cal.data.get("assignment").and_then(|a| a.get("bookerPicks")).is_some_and(madops_base::js::truthy);
        if !pool_ids.iter().any(|u| u == user_id) || (self_serve && !picks) {
            return Err(invalid("userId", "That User does not take bookings on this Calendar.").into());
        }
    }
    if !service_list.is_empty() {
        let when = When { start, path, zone, contact_id, first_name, recipient_zone, reading_zone, now, link: link.as_ref(), products: &products };
        return book_visit(&ctx, db, &place, &cal, &input, &when, origin.as_deref()).await;
    }

    let pool = pool_of(&cal.data);
    let mut keys = vec![cal.id.clone()];
    keys.extend(pool.user_ids.iter().cloned());
    keys.extend(pool.resource_ids.iter().cloned());
    lock_keys(db, &keys).await?;
    let mut rule: Option<Value> = None;
    let occurrences: Vec<Occurrence> = match input.get("recurrence") {
        Some(r) => {
            let made = series_rule_of(r, input.get("exceptDates"), start, end);
            let parsed = SeriesRule::from_value(&made).ok_or_else(|| Error::other("a series rule did not read back"))?;
            let occurrences = series_occurrences(&parsed, &[])?;
            if occurrences.is_empty() {
                return Err(invalid("recurrence", "The rule gives no dates.").into());
            }
            rule = Some(made);
            occurrences
        }
        None => vec![Occurrence { original_date: None, state: "booked", start, end }],
    };
    let first = occurrences[0].clone();
    let last = occurrences[occurrences.len() - 1].clone();
    let setting = setting_of(&ctx, db, &place, &cal.id, &cal.data, first.start, last.end, now, &[]).await?;
    if !visitor {
        refuse_double_booking(&ctx, db, &place, &cal.id, &contact_id, &occurrences, &[], path, None).await?;
    }
    let round_robin = cal.data.get("assignment").and_then(|a| a.get("mode")).and_then(Value::as_str) == Some("round-robin");
    let order = if round_robin && user_id.is_none() { Some(round_robin_order(db, &place, &cal.id, &pool_ids).await?) } else { None };
    let teams = teams_of(&cal.data, user_id, order.as_deref());
    let spans: Vec<Span> = occurrences.iter().map(|o| Span { start: o.start, end: o.end }).collect();
    let on_slots = slot_teams(&ctx, &cal, &setting, &teams, &spans, seats, path, "")?;
    let loose = by_hand_for(&ctx, &setting);
    let team = match on_slots.iter().find(|t| occurrences.iter().all(|o| fits(&setting, t, o.start, o.end, seats, FitOptions::default()).ok)) {
        Some(t) => Some(t.clone()),
        None if self_serve => None,
        None => by_hand_team(&setting, &loose, &teams, &spans, seats, order.is_some()),
    };
    let Some(team) = team else {
        if rule.is_some() {
            let clashing: Vec<String> = occurrences.iter().filter(|o| clashes(&loose, &teams, o, seats)).map(|o| o.original_date.clone().unwrap_or_else(|| "null".into())).collect();
            return Err(invalid("recurrence", format!("These dates clash: {}. Send the series again with them in exceptDates.", clashing.join(", "))).into());
        }
        return Err(refusal(&loose, &teams, start, end, seats, path, order.is_some(), "").into());
    };
    if visitor {
        refuse_double_booking(&ctx, db, &place, &cal.id, &contact_id, &occurrences, &[], path, Some(taken_refusal(&cal, &teams, path, order.is_some()))).await?;
    }

    let booking_id = new_id();
    let payment = payment_of(&cal.data, &lines, str_of(&input, "pay"))?;
    let held = str_of(&payment, "status") == Some("pending") && self_serve;
    let location = location_of(&cal.data, input.get("location"))?;
    let token = self_token(&ctx, db).await?;
    let locale = place_locale(db, &place).await?;
    let manage = manage_link(&booking_id, Some(&token.value));
    let reminders = reminders_for(
        &cal.data,
        &occurrences,
        &zone,
        &ReminderContext {
            first_name: &first_name,
            location: str_of(&location, "kind").unwrap_or(""),
            link: &page_link(cal.slug.as_deref().unwrap_or("")),
            manage_link: Some(&manage),
            recipient_zone: recipient_zone.as_deref(),
            reading_zone: &reading_zone,
            locale: locale.as_deref(),
            now,
        },
    );
    let hold_seconds = cal.data.get("payment").and_then(|p| p.get("holdSeconds")).and_then(Value::as_f64).unwrap_or(600.0);
    let row = insert_booking(
        db,
        &place,
        NewBooking {
            id: booking_id.clone(),
            calendar_id: cal.id.clone(),
            contact_id: contact_id.clone(),
            status: if held { "held" } else { "booked" },
            start: first.start,
            end: first.end,
            zone: zone.clone(),
            seats,
            guests,
            team,
            cal: &cal.data,
            series_end: if rule.is_some() { series_end(&occurrences) } else { None },
            rule,
            hold_expires_at: held.then(|| now + (hold_seconds * 1000.0) as i64),
            payment: payment.clone(),
            location,
            lines,
            total,
            reminders,
            answers,
            link_id: link.as_ref().map(|l| l.id.clone()),
            visit_id: None,
            token,
            import_key: None,
            source: Some(booked_from(&ctx, str_of(&input, "source")).to_owned()),
            title: if self_serve { None } else { str_of(&input, "title").map(str::to_owned) },
            booked_as: booked_as_of(&input, link.as_ref()),
        },
        ctx.now(),
    )
    .await?;
    let mut row = row;
    if ctx.tenant.principal.kind == PrincipalKind::LiveAiAgent {
        db.execute("UPDATE bookings SET made_by_agent = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(&row.id), text(&ctx.tenant.principal.id)]).await?;
    }
    if let Some(link) = &link {
        use_link(&ctx, db, &place, link, now).await?;
    }
    let checkout = if str_of(&payment, "status") == Some("pending") { start_checkout(&ctx, &row, &input, held, None, &products).await? } else { Value::Null };
    log_booking(&ctx, None, &Versioned { row: row.clone(), version: 1 })?;
    link_opportunity(&ctx, db, &place, &row.id, &row.contact_id, opportunity_id.as_deref(), false).await?;
    created(&ctx, &row, &cal.data, on_menu(menu.as_ref(), &cal.id)).await?;
    let reminders = first_reminders(&row)?;
    let occurrences_value = occurrences_out(&row)?;
    if let Some(seen) = with_opportunities(&ctx, db, &place, vec![row.clone()]).await?.into_iter().next() {
        row = seen;
    }
    let mut out = booking_out_at(origin.as_deref(), &row, &[]);
    set(&mut out, "reminders", reminders);
    set(&mut out, "occurrences", Value::Array(occurrences_value));
    set(&mut out, "checkout", checkout);
    set(&mut out, "visit", json!([]));
    Ok(out)
}

async fn book_visit(ctx: &Ctx, db: &Db, place: &Place, lead: &Obj, input: &Value, when: &When<'_>, origin: Option<&str>) -> Result<Value, Error> {
    let menu = menu_of(db, place).await?;
    let all_services = menu_services(menu.as_ref());
    struct Service {
        cal: Obj,
        add_ons: Vec<Value>,
        price: Value,
    }
    let mut services: Vec<Service> = Vec::new();
    let answers = input.get("answers").cloned().unwrap_or_else(|| json!({}));
    for (i, service) in input.get("services").and_then(Value::as_array).cloned().unwrap_or_default().iter().enumerate() {
        let service_id = str_of(service, "calendarId").unwrap_or("");
        let cal = if service_id == lead.id { lead.clone() } else { bookable_calendar(ctx, db, place, service_id, false, false).await? };
        require_answers(ctx, &cal.data, &answers)?;
        let entry = all_services.iter().find(|s| str_of(s, "calendarId") == Some(cal.id.as_str()));
        let price = entry.and_then(|e| e.get("price")).filter(|p| !p.is_null()).cloned().or_else(|| cal.data.get("payment").and_then(|p| p.get("price")).filter(|p| !p.is_null()).cloned()).unwrap_or(Value::Null);
        let picked = pick_add_ons(&add_ons_of(&cal.data, &cal.id, menu.as_ref()), service.get("addOnIds").and_then(Value::as_array).map_or(&[][..], Vec::as_slice), &format!("services.{i}.addOnIds"))?;
        services.push(Service { cal, add_ons: picked, price });
    }
    let mut keys: Vec<String> = Vec::new();
    for s in &services {
        let pool = pool_of(&s.cal.data);
        keys.push(s.cal.id.clone());
        keys.extend(pool.user_ids);
        keys.extend(pool.resource_ids);
    }
    lock_keys(db, &keys).await?;
    let mut at = when.start;
    struct Planned {
        cal: Obj,
        start: i64,
        end: i64,
        team: Team,
        lines: Vec<Value>,
    }
    let mut plan: Vec<Planned> = Vec::new();
    for s in &services {
        let end = at + (num(s.cal.data.get("durationMinutes")) as i64 + extra_minutes(&s.add_ons)) * MINUTE;
        let mut setting = setting_of(ctx, db, place, &s.cal.id, &s.cal.data, at, end, when.now, &[]).await?;
        let round_robin = s.cal.data.get("assignment").and_then(|a| a.get("mode")).and_then(Value::as_str) == Some("round-robin");
        let order = if round_robin { Some(round_robin_order(db, place, &s.cal.id, &strings_of(s.cal.data.get("assignment").and_then(|a| a.get("userIds")))).await?) } else { None };
        let teams = teams_of(&s.cal.data, None, order.as_deref());
        for p in &plan {
            setting.busy.push(Busy {
                block_id: None,
                booking_id: None,
                calendar_id: Some(p.cal.id.clone()),
                user_ids: p.team.user_ids.clone(),
                resource_ids: p.team.resource_ids.clone(),
                start: p.start,
                end: p.end,
                seats: 1,
                buffer_before: 0,
                buffer_after: 0,
            });
        }
        let span = [Span { start: at, end }];
        let on_slots = if plan.is_empty() { slot_teams(ctx, &s.cal, &setting, &teams, &span, 1, when.path, "")? } else { teams.clone() };
        let loose = by_hand_for(ctx, &setting);
        let team = match on_slots.iter().find(|t| fits(&setting, t, at, end, 1, FitOptions::default()).ok) {
            Some(t) => Some(t.clone()),
            None if self_service(ctx) => None,
            None => by_hand_team(&setting, &loose, &teams, &span, 1, round_robin),
        };
        let Some(team) = team else { return Err(refusal(&loose, &teams, at, end, 1, when.path, teams.len() > 1, "").into()) };
        let mut lines: Vec<Value> = Vec::new();
        if !s.price.is_null() {
            lines.push(json!({ "kind": "service", "name": s.cal.data.get("name"), "amount": s.price }));
        }
        for a in &s.add_ons {
            lines.push(json!({ "kind": "add-on", "name": a.get("name"), "amount": a.get("price") }));
        }
        plan.push(Planned { cal: s.cal.clone(), start: at, end, team, lines });
        at = end;
    }
    if plan.is_empty() {
        return Err(invalid("services", "Pick at least one service.").into());
    }
    for p in when.products {
        plan[0].lines.push(p.line.clone());
    }
    let all_lines: Vec<Value> = plan.iter().flat_map(|p| p.lines.clone()).collect();
    let lead_cal = plan[0].cal.data.clone();
    let payment = payment_of(&lead_cal, &all_lines, str_of(input, "pay"))?;
    let held = str_of(&payment, "status") == Some("pending") && self_service(ctx);
    let hold_seconds = lead_cal.get("payment").and_then(|p| p.get("holdSeconds")).and_then(Value::as_f64).unwrap_or(600.0);
    let visit_id = new_id();
    let mut made: Vec<BookingRow> = Vec::new();
    let mut visit_link = String::new();
    let locale = place_locale(db, place).await?;
    for (i, p) in plan.iter().enumerate() {
        let location = location_of(&p.cal.data, None)?;
        let booking_id = if i == 0 { visit_id.clone() } else { new_id() };
        let token = self_token(ctx, db).await?;
        if i == 0 {
            visit_link = manage_link(&booking_id, Some(&token.value));
        }
        let mut own_payment = payment.clone();
        if i > 0 {
            set(&mut own_payment, "paid", Value::Null);
            set(&mut own_payment, "due", Value::Null);
        }
        let reminders = reminders_for(
            &p.cal.data,
            &[Occurrence { original_date: None, state: "booked", start: p.start, end: p.end }],
            &when.zone,
            &ReminderContext {
                first_name: &when.first_name,
                recipient_zone: when.recipient_zone.as_deref(),
                reading_zone: &when.reading_zone,
                location: str_of(&location, "kind").unwrap_or(""),
                link: &page_link(p.cal.slug.as_deref().unwrap_or("")),
                manage_link: Some(&visit_link),
                locale: locale.as_deref(),
                now: when.now,
            },
        );
        made.push(
            insert_booking(
                db,
                place,
                NewBooking {
                    id: booking_id,
                    calendar_id: p.cal.id.clone(),
                    contact_id: when.contact_id.clone(),
                    status: if held { "held" } else { "booked" },
                    start: p.start,
                    end: p.end,
                    zone: when.zone.clone(),
                    seats: 1,
                    guests: Vec::new(),
                    team: p.team.clone(),
                    cal: &p.cal.data,
                    rule: None,
                    series_end: None,
                    hold_expires_at: held.then(|| when.now + (hold_seconds * 1000.0) as i64),
                    payment: own_payment,
                    location,
                    lines: p.lines.clone(),
                    total: total_of(&p.lines)?,
                    reminders,
                    answers: answers.clone(),
                    link_id: when.link.map(|l| l.id.clone()),
                    visit_id: Some(visit_id.clone()),
                    token,
                    import_key: None,
                    source: Some(booked_from(ctx, str_of(input, "source")).to_owned()),
                    title: None,
                    booked_as: booked_as_of(input, when.link),
                },
                ctx.now(),
            )
            .await?,
        );
    }
    if let Some(link) = when.link {
        use_link(ctx, db, place, link, when.now).await?;
    }
    let lead_row = made[0].clone();
    let checkout = if str_of(&payment, "status") == Some("pending") { start_checkout(ctx, &lead_row, input, held, Some(&total_of(&all_lines)?), when.products).await? } else { Value::Null };
    for row in &made {
        log_booking(ctx, None, &Versioned { row: row.clone(), version: 1 })?;
        let cal = plan.iter().find(|p| p.cal.id == row.calendar_id).map_or(&lead.data, |p| &p.cal.data);
        created(ctx, row, cal, true).await?;
    }
    link_opportunity(ctx, db, place, &lead_row.id, &lead_row.contact_id, str_of(input, "opportunityId"), false).await?;
    let lead_out = with_opportunities(ctx, db, place, vec![lead_row.clone()]).await?.into_iter().next().unwrap_or(lead_row);
    let mut out = booking_out_at(origin, &lead_out, &[]);
    set(&mut out, "occurrences", json!([]));
    set(&mut out, "checkout", checkout);
    set(&mut out, "visit", Value::Array(made[1..].iter().map(|row| booking_out_at(origin, row, &[])).collect()));
    Ok(out)
}

fn to_lower(s: &str) -> String {
    s.to_lowercase()
}

pub fn named_occurrence(row: &BookingRow, date: &str) -> Result<OccurrenceRead, Error> {
    if row.recurrence.is_none() {
        return Err(invalid("occurrenceDate", "Only a series has occurrences.").into());
    }
    match occurrence_of(&row.occurrence_source(), Some(date))? {
        Some(found) => Ok(found),
        None => Err(invalid("occurrenceDate", format!("The series has no occurrence on {date}.")).into()),
    }
}

#[derive(Default)]
pub struct Entry {
    pub state: Option<&'static str>,
    pub start: Option<Value>,
    pub end: Option<Value>,
    pub status: Option<Option<String>>,
    pub reschedules: Option<i64>,
}

impl Entry {
    pub fn placed(state: &'static str) -> Self {
        Entry { state: Some(state), start: Some(Value::Null), end: Some(Value::Null), ..Default::default() }
    }
}

pub fn with_entry(exceptions: &Value, original_date: &str, change: &Entry) -> Value {
    let list: Vec<Value> = exceptions.as_array().cloned().unwrap_or_default();
    let mut next = Map::new();
    next.insert("originalDate".into(), json!(original_date));
    next.insert("state".into(), json!("kept"));
    next.insert("start".into(), Value::Null);
    next.insert("end".into(), Value::Null);
    if let Some(Value::Object(found)) = list.iter().find(|e| str_of(e, "originalDate") == Some(original_date)) {
        for (k, v) in found {
            next.insert(k.clone(), v.clone());
        }
    }
    if let Some(state) = change.state {
        next.insert("state".into(), json!(state));
    }
    if let Some(start) = &change.start {
        next.insert("start".into(), start.clone());
    }
    if let Some(end) = &change.end {
        next.insert("end".into(), end.clone());
    }
    if let Some(n) = change.reschedules {
        next.insert("reschedules".into(), json!(n));
    }
    match &change.status {
        Some(None) => {
            next.shift_remove("status");
        }
        Some(Some(s)) => {
            next.insert("status".into(), json!(s));
        }
        None => {}
    }
    let reschedules = next.get("reschedules").and_then(Value::as_f64).unwrap_or(0.0);
    if next.get("state").and_then(Value::as_str) == Some("kept") && next.get("status").is_none() && reschedules == 0.0 {
        return Value::Array(list.into_iter().filter(|e| str_of(e, "originalDate") != Some(original_date)).collect());
    }
    let next = Value::Object(next);
    if list.iter().any(|e| str_of(e, "originalDate") == Some(original_date)) {
        Value::Array(list.into_iter().map(|e| if str_of(&e, "originalDate") == Some(original_date) { next.clone() } else { e }).collect())
    } else {
        let mut all = list;
        all.push(next);
        Value::Array(all)
    }
}

async fn still_free(db: &Db, place: &Place, row: &BookingRow, now: i64) -> Result<bool, Error> {
    let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let mut keys = vec![cal.id.clone()];
    keys.extend(row.user_ids.iter().cloned());
    keys.extend(row.resource_ids.iter().cloned());
    lock_keys(db, &keys).await?;
    let setting = setting_for(db, place, &cal.id, &cal.data, row.start_at, row.end_at, now, std::slice::from_ref(&row.id)).await?;
    let team = Team { user_ids: row.user_ids.clone(), resource_ids: row.resource_ids.clone() };
    Ok(fits(&setting, &team, row.start_at, row.end_at, row.seats, FitOptions { open: None, skip_rules: true }).ok)
}

fn change_start(row: &BookingRow, occurrence_date: Option<&str>, now: i64) -> Result<i64, Error> {
    if row.recurrence.is_none() {
        return Ok(row.start_at);
    }
    if let Some(date) = occurrence_date {
        if let Some(named) = occurrence_of(&row.occurrence_source(), Some(date))? {
            return Ok(named.start);
        }
    }
    let mut next: Vec<OccurrenceRead> = occurrences_read(&row.occurrence_source(), None)?.into_iter().filter(|o| !o.cancelled && o.end > now).collect();
    next.sort_by_key(|o| o.start);
    Ok(next.first().map_or(row.start_at, |o| o.start))
}

pub fn cut_off_words(hours: f64) -> String {
    if hours == 24.0 {
        return "a day".into();
    }
    if hours > 24.0 && hours % 24.0 == 0.0 {
        return format!("{} days", js_number(hours / 24.0));
    }
    if hours == 1.0 { "an hour".into() } else { format!("{} hours", js_number(hours)) }
}

pub fn refuse_past_cut_off(cal: &Value, start: i64, now: i64, what: &str) -> Result<(), ToolError> {
    let Some(hours) = cal.get("selfServiceUntilHours").and_then(Value::as_f64) else { return Ok(()) };
    if ((start - now) as f64) < hours * 3_600_000.0 {
        return Err(forbidden(
            format!("This appointment can no longer be {what} online: changes close {} before it starts. Contact the business to change it.", cut_off_words(hours)),
            None,
        ));
    }
    Ok(())
}

fn service_error(name: &str, error: Error) -> Error {
    match error {
        Error::Tool(e) => for_service(name, e).into(),
        other => other,
    }
}

async fn within_self_service(ctx: &Ctx, db: &Db, place: &Place, row: &BookingRow, now: i64, what: &str, occurrence_date: Option<&str>) -> Result<(), Error> {
    if !self_service(ctx) {
        return Ok(());
    }
    let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    match refuse_past_cut_off(&cal.data, change_start(row, occurrence_date, now)?, now, what) {
        Ok(()) => Ok(()),
        Err(error) if row.visit_id.is_some() => Err(for_service(cal.str("name").unwrap_or(""), error).into()),
        Err(error) => Err(error.into()),
    }
}

async fn token_booking(db: &Db, place: &Place, id: &str, token: Option<&str>) -> Result<Versioned, Error> {
    let refused = || -> Error { ToolError::new(ErrorCode::Unauthenticated, "This link does not open that booking.").into() };
    let found = rows(db, "SELECT public_token FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
    let held = found.first().map(|r| r.str("public_token"));
    match (token, held) {
        (Some(token), Some(Some(held))) if held == token => {}
        _ => return Err(refused()),
    }
    let versions = lock_records(db, place, &[id.to_owned()]).await?;
    if booking_trashed(db, place, id).await? || erased_among(db, place, &[id.to_owned()]).await?.contains(id) {
        return Err(refused());
    }
    let Some(row) = load_booking(db, place, id).await? else { return Err(not_found().into()) };
    Ok(Versioned { row, version: versions.get(id).copied().unwrap_or(1) })
}

async fn answer_of(ctx: &Ctx, db: &Db, place: &Place, origin: Option<&str>, row: &BookingRow, notes_id: &str) -> Result<Value, Error> {
    let notes = notes_of(db, place, &[notes_id.to_owned()]).await?;
    let out = with_opportunities(ctx, db, place, vec![row.clone()]).await?.into_iter().next().unwrap_or_else(|| row.clone());
    let mut answer = booking_out_at(origin, &out, notes_for(&notes, notes_id));
    set(&mut answer, "occurrences", Value::Array(occurrences_out(row)?));
    Ok(answer)
}

async fn visit_calendars(db: &Db, place: &Place, visit: &[BookingRow]) -> Result<HashMap<String, Obj>, Error> {
    let mut cals: HashMap<String, Obj> = HashMap::new();
    for r in visit {
        if !cals.contains_key(&r.calendar_id) {
            cals.insert(r.calendar_id.clone(), get_object(db, place, kinds::CALENDAR, &r.calendar_id, Find { lock: false, trash: true }).await?);
        }
    }
    Ok(cals)
}

fn time_notice(kind: &str, teller: bool, items: &[Value], index: usize, visit: &str, tells: bool) -> Vec<Value> {
    if teller {
        return vec![json!({ "kind": kind, "items": items, "visit": visit })];
    }
    match items.get(index) {
        Some(item) if tells => vec![json!({ "kind": kind, "items": [item], "staffOnly": true })],
        _ => Vec::new(),
    }
}

#[allow(clippy::too_many_arguments)]
async fn move_visit(ctx: &Ctx, db: &Db, place: &Place, origin: Option<&str>, row: &BookingRow, visit: &[BookingRow], input: &Value, proven_by: Option<&'static str>) -> Result<Value, Error> {
    let now = ctx.now();
    let mut answer = row.clone();
    let ids: Vec<String> = visit.iter().map(|r| r.id.clone()).collect();
    let versions = lock_records(db, place, &ids).await?;
    let cals = visit_calendars(db, place, visit).await?;
    let mut keys: Vec<String> = Vec::new();
    for r in visit {
        keys.push(r.calendar_id.clone());
        keys.extend(r.user_ids.iter().cloned());
        keys.extend(r.resource_ids.iter().cloned());
    }
    lock_keys(db, &keys).await?;
    let anchor = visit_anchor(row, visit);
    let asked_zone = str_of(input, "timeZone").map_or_else(|| anchor.time_zone.clone(), str::to_owned);
    let start_at = start_of(input, &asked_zone)?;
    let (start, path) = (start_at.at, start_at.path);
    let zone = kept_zone(ctx, anchor, asked_zone);
    let by = start - anchor.start_at;
    if by == 0 && zone == anchor.time_zone {
        return Ok(kept(ctx, answer_of(ctx, db, place, origin, row, &row.id).await?));
    }
    let keeps = keeps_time(ctx, "visit");
    struct Planned<'a> {
        was: &'a BookingRow,
        cal: &'a Obj,
        start: i64,
        end: i64,
    }
    let mut plan: Vec<Planned> = Vec::new();
    for (i, r) in visit.iter().enumerate() {
        let Some(cal) = cals.get(&r.calendar_id) else { return Err(not_found().into()) };
        let s = r.start_at + by;
        let e = r.end_at + by;
        let checked: Result<(), Error> = async {
            if self_service(ctx) {
                refuse_past_cut_off(&cal.data, r.start_at, now, "moved")?;
            }
            let team = Team { user_ids: r.user_ids.clone(), resource_ids: r.resource_ids.clone() };
            let setting = by_hand_for(ctx, &setting_of(ctx, db, place, &cal.id, &cal.data, s, e, now, &ids).await?);
            if i == 0 {
                slot_teams(ctx, cal, &setting, std::slice::from_ref(&team), &[Span { start: s, end: e }], r.seats, path, &keeps)?;
            }
            let fit = fits(&setting, &team, s, e, r.seats, FitOptions::default());
            if !fit.ok {
                return Err(refused(&setting, &fit, s, e, path, &keeps).into());
            }
            let occurrence = Occurrence { original_date: None, state: "booked", start: s, end: e };
            refuse_double_booking(ctx, db, place, &cal.id, &r.contact_id, &[occurrence], &ids, path, taken_on_move(ctx, cal, path, &keeps)).await
        }
        .await;
        if let Err(error) = checked {
            return Err(service_error(cal.str("name").unwrap_or(""), error));
        }
        plan.push(Planned { was: r, cal, start: s, end: e });
    }
    let link = visit_manage_link(db, place, row).await?;
    let has_reminders = plan.iter().any(|p| p.cal.data.get("reminders").and_then(Value::as_array).is_some_and(|r| !r.is_empty()));
    let who = if has_reminders { recipient_of(ctx, &row.contact_id, None, None).await? } else { Recipient { first_name: String::new(), zone: None } };
    let items: Vec<Value> = plan.iter().map(|p| json!({ "date": null, "start": iso_ms(p.start), "previousStart": iso_ms(p.was.start_at), "service": p.cal.data.get("name") })).collect();
    let teller = plan.iter().position(|p| tells_contact(&p.cal.data, "moved"));
    let visit_id = row.visit_id.clone().unwrap_or_else(|| row.id.clone());
    let locale = place_locale(db, place).await?;
    for (i, p) in plan.iter().enumerate() {
        let notice = time_notice("moved", teller == Some(i), &items, i, &visit_id, tells_changes(&p.cal.data, "moved"));
        let reading_zone = if has_reminders { zone_for_contact(db, place, &source_of(p.was), &zone, &p.was.contact_id, &p.cal.data, now).await? } else { zone.clone() };
        let fresh = reminders_for(
            &p.cal.data,
            &[Occurrence { original_date: None, state: "booked", start: p.start, end: p.end }],
            &zone,
            &ReminderContext {
                first_name: &who.first_name,
                recipient_zone: who.zone.as_deref(),
                reading_zone: &reading_zone,
                location: str_of(&p.was.location, "kind").unwrap_or(""),
                link: &page_link(p.cal.slug.as_deref().unwrap_or("")),
                manage_link: Some(&link),
                locale: locale.as_deref(),
                now,
            },
        );
        let mut next = p.was.clone();
        next.start_at = p.start;
        next.end_at = p.end;
        next.time_zone = zone.clone();
        next.reschedules = Some(p.was.reschedules.unwrap_or(0) + 1);
        let mut reminders = remove_reminders(&p.was.reminder_list(), None, "The booking moved.");
        reminders.extend(fresh);
        next.reminders = Value::Array(reminders);
        next.notices = Value::Array(with_notices(&p.was.notices, notice, now));
        let saved = update_booking(db, place, &next, ctx.now()).await?;
        log_booking(ctx, Some(&Versioned { row: p.was.clone(), version: versions.get(&p.was.id).copied().unwrap_or(1) }), &saved)?;
        recheck_clashes_elsewhere(ctx, db, place, &timed(p.was), ctx.now()).await?;
        moved_event(ctx, p.was, &saved.row, &p.cal.data, &Moved { date: None, start: p.start, end: p.end, previous_start: p.was.start_at }, proven_by, 1).await?;
        if p.was.id == row.id {
            answer = saved.row;
        }
    }
    answer_of(ctx, db, place, origin, &answer, &answer.id).await
}

async fn cancel_payments(ctx: &Ctx, db: &Db, place: &Place, cancelling: &[BookingRow]) -> Result<HashMap<String, Value>, Error> {
    let mut left: HashMap<String, Value> = cancelling.iter().map(|r| (r.id.clone(), r.payment.clone())).collect();
    let Some(named) = cancelling.first() else { return Ok(left) };
    let visit_id = match &named.visit_id {
        Some(v) if named.recurrence.is_none() => v.clone(),
        _ => {
            for r in cancelling {
                let (payment, _) = refund_if_due(ctx, db, place, r).await?;
                left.insert(r.id.clone(), payment);
            }
            return Ok(left);
        }
    };
    let all: Vec<BookingRow> = rows(
        db,
        &format!("SELECT {BOOKING_COLUMNS} FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND visit_id = $3 ORDER BY start_at, id"),
        &[text(&place.sub_account_id), text(&place.account_id), text(&visit_id)],
    )
    .await?
    .iter()
    .map(BookingRow::from_row)
    .collect();
    let going: Vec<&str> = cancelling.iter().map(|r| r.id.as_str()).collect();
    let payer = cancelling.iter().find(|r| r.id == visit_id).or_else(|| all.iter().find(|r| r.id == visit_id)).cloned();
    let attended = all.iter().any(|r| r.status == "showed" || r.status == "no-show");
    let still_on = all.iter().any(|r| !going.contains(&r.id.as_str()) && r.status != "cancelled");
    let Some(payer) = payer else { return Ok(left) };
    if attended || still_on {
        return Ok(left);
    }
    let (paid, changed) = refund_if_due(ctx, db, place, &payer).await?;
    if !changed {
        return Ok(left);
    }
    let follows = |r: &BookingRow| -> Value {
        if r.id == payer.id {
            return paid.clone();
        }
        let mut p = r.payment.clone();
        set(&mut p, "status", paid.get("status").cloned().unwrap_or(Value::Null));
        p
    };
    for r in cancelling {
        left.insert(r.id.clone(), follows(r));
    }
    let others: Vec<&BookingRow> = all.iter().filter(|r| !going.contains(&r.id.as_str())).collect();
    let versions = lock_records(db, place, &others.iter().map(|r| r.id.clone()).collect::<Vec<_>>()).await?;
    for r in others {
        let mut next = r.clone();
        next.payment = follows(r);
        let saved = update_booking(db, place, &next, ctx.now()).await?;
        log_booking(ctx, Some(&Versioned { row: r.clone(), version: versions.get(&r.id).copied().unwrap_or(1) }), &saved)?;
    }
    Ok(left)
}

#[allow(clippy::too_many_arguments)]
async fn cancel_visit(ctx: &Ctx, db: &Db, place: &Place, origin: Option<&str>, row: &BookingRow, visit: &[BookingRow], reason: Option<&str>, proven_by: Option<&'static str>) -> Result<Value, Error> {
    let now = ctx.now();
    let mut answer = row.clone();
    let versions = lock_records(db, place, &visit.iter().map(|r| r.id.clone()).collect::<Vec<_>>()).await?;
    let cals = visit_calendars(db, place, visit).await?;
    let mut plan: Vec<(&BookingRow, &Obj)> = Vec::new();
    for r in visit {
        let Some(cal) = cals.get(&r.calendar_id) else { return Err(not_found().into()) };
        if self_service(ctx) {
            if let Err(error) = refuse_past_cut_off(&cal.data, r.start_at, now, "cancelled") {
                return Err(for_service(cal.str("name").unwrap_or(""), error).into());
            }
        }
        plan.push((r, cal));
    }
    let payments = cancel_payments(ctx, db, place, visit).await?;
    let visit_id = row.visit_id.clone().unwrap_or_else(|| row.id.clone());
    if visit.iter().any(|r| r.status == "held") {
        close_checkout(ctx, &visit_id, CLOSE_CHECKOUT).await?;
    }
    let items: Vec<Value> = plan.iter().map(|(was, cal)| json!({ "date": null, "start": null, "previousStart": iso_ms(was.start_at), "service": cal.data.get("name") })).collect();
    let teller = plan.iter().position(|(_, cal)| tells_contact(&cal.data, "cancelled"));
    for (i, (was, cal)) in plan.iter().enumerate() {
        let notice = time_notice("cancelled", teller == Some(i), &items, i, &visit_id, tells_changes(&cal.data, "cancelled"));
        let mut next = (*was).clone();
        next.status = "cancelled".into();
        next.cancelled_at = Some(now);
        next.hold_expires_at = None;
        next.reminders = Value::Array(remove_reminders(&was.reminder_list(), None, "The booking was cancelled."));
        next.payment = payments.get(&was.id).cloned().unwrap_or_else(|| was.payment.clone());
        next.notices = Value::Array(with_notices(&was.notices, notice, now));
        let saved = update_booking(db, place, &next, ctx.now()).await?;
        log_booking(ctx, Some(&Versioned { row: (*was).clone(), version: versions.get(&was.id).copied().unwrap_or(1) }), &saved)?;
        recheck_clashes_elsewhere(ctx, db, place, &timed(was), ctx.now()).await?;
        cancelled_event(ctx, was, &cal.data, None, was.start_at, reason, proven_by, 1).await?;
        if was.id == row.id {
            answer = saved.row;
        }
    }
    answer_of(ctx, db, place, origin, &answer, &answer.id).await
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let origin = crate::tools::common::booking_origin(&ctx).await?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = visible_booking(&ctx, db, &place, str_of(&input, "id").unwrap_or(""), false).await?.row;
    if booking_trashed(db, &place, &row.id).await? {
        return Err(not_found().into());
    }
    let notes = notes_of(db, &place, std::slice::from_ref(&row.id)).await?;
    let out = with_opportunities(&ctx, db, &place, vec![row.clone()]).await?.into_iter().next().unwrap_or_else(|| row.clone());
    let whole = booking_out_at(origin.as_deref(), &out, notes_for(&notes, &row.id));
    let mut answer = match str_of(&input, "occurrenceDate") {
        None => whole,
        Some(date) => occurrence_out(&whole, &named_occurrence(&row, date)?),
    };
    set(&mut answer, "occurrences", Value::Array(occurrences_out(&row)?));
    Ok(answer)
}

async fn preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let cal = bookable_calendar(&ctx, db, &place, str_of(&input, "calendarId").unwrap_or(""), true, false).await?;
    let zone = str_of(&input, "timeZone").map_or_else(|| cal.str("timeZone").unwrap_or("").to_owned(), str::to_owned);
    let start = start_of(&input, &zone)?.at;
    let minutes = input.get("durationMinutes").and_then(Value::as_f64).map_or(num(cal.data.get("durationMinutes")) as i64, |m| m as i64);
    let end = start + minutes * MINUTE;
    let r = input.get("recurrence").cloned().unwrap_or(Value::Null);
    if let Some(problem) = rule_problem(&rule_of(&r)) {
        return Err(invalid("recurrence.rule", problem).into());
    }
    let user_id = str_of(&input, "userId");
    let pool_ids = strings_of(cal.data.get("assignment").and_then(|a| a.get("userIds")));
    if let Some(user_id) = user_id {
        if !pool_ids.iter().any(|u| u == user_id) {
            return Err(invalid("userId", "That User does not take bookings on this Calendar.").into());
        }
    }
    let made = series_rule_of(&r, input.get("exceptDates"), start, end);
    let parsed = SeriesRule::from_value(&made).ok_or_else(|| Error::other("a series rule did not read back"))?;
    let occurrences = series_occurrences(&parsed, &[])?;
    let (Some(first), Some(last)) = (occurrences.first(), occurrences.last()) else { return Err(invalid("recurrence", "The rule gives no dates.").into()) };
    let seats = if num(cal.data.get("seats")) > 1.0 { input.get("seats").and_then(Value::as_f64).map_or(1, |s| s as i64) } else { 1 };
    let loose = by_hand_for(&ctx, &setting_of(&ctx, db, &place, &cal.id, &cal.data, first.start, last.end, ctx.now(), &[]).await?);
    let round_robin = cal.data.get("assignment").and_then(|a| a.get("mode")).and_then(Value::as_str) == Some("round-robin");
    let order = if round_robin && user_id.is_none() { Some(round_robin_order(db, &place, &cal.id, &pool_ids).await?) } else { None };
    let teams = teams_of(&cal.data, user_id, order.as_deref());
    let out: Vec<Value> = occurrences
        .iter()
        .map(|o| json!({ "originalDate": o.original_date.clone().unwrap_or_default(), "start": iso_ms(o.start), "end": iso_ms(o.end), "clash": clashes(&loose, &teams, o, seats) }))
        .collect();
    Ok(json!({ "occurrences": out }))
}

pub fn rule_of(r: &Value) -> Rule {
    Rule {
        rule: str_of(r, "rule").unwrap_or("").to_owned(),
        time_zone: str_of(r, "timeZone").unwrap_or("").to_owned(),
        starts_on: str_of(r, "startsOn").unwrap_or("").to_owned(),
        starts_at: str_of(r, "startsAt").map(str::to_owned),
        count: r.get("count").and_then(Value::as_f64),
        until: str_of(r, "until").map(str::to_owned),
    }
}

fn asked_of(input: &Value, keys: &[&str]) -> Value {
    let mut out = Map::new();
    if let Value::Object(map) = input {
        for (k, v) in map {
            if !keys.contains(&k.as_str()) {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    Value::Object(out)
}

struct Move {
    was: OccurrenceRead,
    now: Occurrence,
}

fn segments_with_time(segments: &[Value], time: &str) -> Vec<Value> {
    segments
        .iter()
        .map(|s| {
            let mut s = s.clone();
            set(&mut s, "startsAt", json!(time));
            s
        })
        .collect()
}

async fn reschedule(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let out = reschedule_booking(input, &ctx).await?;
    Ok(visitor_answer(&ctx, out))
}

async fn reschedule_booking(input: Value, ctx: &Ctx) -> Result<Value, Error> {
    let origin = crate::tools::common::booking_origin(ctx).await?;
    let origin = origin.as_deref();
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let place = &place;
    let now = ctx.now();
    let id = str_of(&input, "id").unwrap_or("").to_owned();
    let occurrence_date = str_of(&input, "occurrenceDate");
    let series_starts_at = str_of(&input, "seriesStartsAt");
    let asked_scope = str_of(&input, "scope");
    lock_visit(db, place, &id).await?;
    let found = if is_visitor(ctx) { token_booking(db, place, &id, str_of(&input, "token")).await? } else { visible_booking(ctx, db, place, &id, true).await? };
    let visit = visit_rows(db, place, &found.row).await?;
    if visit.is_none() {
        within_self_service(ctx, db, place, &found.row, now, "moved", occurrence_date).await?;
    }
    let before = found;
    let row = before.row.clone();
    if visit.is_none() && row.status == "cancelled" {
        return Err(invalid("id", "This booking is cancelled, so it cannot move.").into());
    }
    let mut proven_by: Option<&'static str> = None;
    if ctx.tenant.principal.kind == PrincipalKind::LiveAiAgent {
        let asked = asked_of(&input, &["code", "token"]);
        proven_by = require_verified(ctx, Some(&row.contact_id), row.made_by_agent.as_deref(), Some(row.created_at), str_of(&input, "code"), json!({ "tool": "calendars.bookings.reschedule", "input": asked })).await?;
    }
    let guests = row.guests.as_array().cloned().unwrap_or_default();
    if !matches!(guest_sender(ctx), Sender::Null) && !guests.is_empty() {
        let emails: Vec<String> = guests.iter().map(|g| str_of(g, "email").unwrap_or("").to_owned()).collect();
        if let Some(over) = count_visitor_sends(ctx, &emails, Some(None)).await? {
            return Err(over.into());
        }
    }
    if series_starts_at.is_some() && row.recurrence.is_none() {
        return Err(invalid("seriesStartsAt", "Only a series has a start time for all its occurrences.").into());
    }
    if asked_scope.is_some_and(|s| s != "all") && row.recurrence.is_none() {
        return Err(invalid("scope", "Only a series has occurrences to choose among.").into());
    }
    if asked_scope.is_some_and(|s| s != "all") && occurrence_date.is_none() {
        return Err(invalid("occurrenceDate", "Name the occurrence the move starts at with occurrenceDate.").into());
    }
    if series_starts_at.is_some() && asked_scope.is_some_and(|s| s != "all") {
        return Err(invalid("scope", "seriesStartsAt moves every occurrence: leave scope out, or give \"all\".").into());
    }
    if let Some(visit) = &visit {
        if let Some(date) = occurrence_date {
            named_occurrence(&row, date)?;
        }
        return move_visit(ctx, db, place, origin, &row, visit, &input, proven_by).await;
    }
    let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let mut keys = vec![cal.id.clone()];
    keys.extend(row.user_ids.iter().cloned());
    keys.extend(row.resource_ids.iter().cloned());
    lock_keys(db, &keys).await?;
    let team = Team { user_ids: row.user_ids.clone(), resource_ids: row.resource_ids.clone() };
    let zone = str_of(&input, "timeZone").map_or_else(|| row.time_zone.clone(), str::to_owned);
    let scope = if series_starts_at.is_some() { "all" } else { asked_scope.unwrap_or(if occurrence_date.is_none() { "all" } else { "this" }) };
    let mut next: BookingRow;
    let moves: Vec<Move>;
    if let (Some(rule), true) = (&row.recurrence, series_starts_at.is_some() || scope != "this") {
        let raw = row.recurrence_raw.clone();
        let mut next_rule = raw.clone();
        let mut exceptions = row.exceptions_raw.clone();
        let path: &str;
        let all = occurrences_read(&row.occurrence_source(), None)?;
        let upcoming_at = all.iter().rposition(|o| o.state != "moved" && o.start <= now).map_or(0, |i| i + 1);
        let upcoming = all.get(upcoming_at);
        let raw_segments: Option<Vec<Value>> = raw.get("segments").and_then(Value::as_array).cloned();
        if let Some(time) = series_starts_at {
            path = "seriesStartsAt";
            match upcoming {
                None => {}
                Some(_) if upcoming_at == 0 => {
                    set(&mut next_rule, "startsAt", json!(time));
                    match &raw_segments {
                        Some(segments) => set(&mut next_rule, "segments", Value::Array(segments_with_time(segments, time))),
                        None => {
                            if let Value::Object(map) = &mut next_rule {
                                map.shift_remove("segments");
                            }
                        }
                    }
                }
                Some(upcoming) => {
                    let from = upcoming.original_date.clone().unwrap_or_default();
                    let segments = raw_segments.clone().unwrap_or_default();
                    let seg_from = |s: &Value| str_of(s, "from").unwrap_or("").to_owned();
                    let mut placed: Vec<Value> = segments.iter().filter(|s| seg_from(s) < from).cloned().collect();
                    placed.push(json!({ "from": from, "startsAt": time, "dayOffset": segment_at(rule, &from).map_or(0, |s| s.day_offset) }));
                    placed.extend(segments_with_time(&segments.iter().filter(|s| seg_from(s) > from).cloned().collect::<Vec<_>>(), time));
                    set(&mut next_rule, "segments", Value::Array(placed));
                }
            }
        } else {
            let Some(date) = occurrence_date else { return Err(invalid("occurrenceDate", "Name the occurrence to move, or give seriesStartsAt to move the whole series.").into()) };
            let start_at = start_of(&input, &zone)?;
            path = start_at.path;
            let named = named_occurrence(&row, date)?;
            if named.cancelled {
                return Err(invalid("occurrenceDate", format!("The occurrence on {date} is cancelled.")).into());
            }
            let from = if scope == "all" { upcoming.cloned() } else { Some(named.clone()) };
            let local = local_of(start_at.at, &rule.rule.time_zone);
            if let Some(from) = &from {
                let segment = SeriesSegment { from: from.original_date.clone().unwrap_or_default(), starts_at: local.time.clone(), day_offset: days_between(named.original_date.as_deref().unwrap_or(""), &local.date) };
                match with_segment(rule, &segment) {
                    Some(segments) => set(&mut next_rule, "segments", Value::Array(segments.iter().map(SeriesSegment::to_value).collect())),
                    None => {
                        if let Value::Object(map) = &mut next_rule {
                            map.shift_remove("segments");
                        }
                    }
                }
            }
            if let Some(from) = &from {
                if named.state == "moved" && named.original_date.clone().unwrap_or_default() >= from.original_date.clone().unwrap_or_default() {
                    exceptions = with_entry(&row.exceptions_raw, named.original_date.as_deref().unwrap_or(""), &Entry::placed("kept"));
                }
            }
        }
        let was: Vec<OccurrenceRead> = occurrences_read(&row.occurrence_source(), None)?;
        let parsed_rule = SeriesRule::from_value(&next_rule).ok_or_else(|| Error::other("a series rule did not read back"))?;
        let parsed_exceptions = SeriesException::list(&exceptions);
        let placed = occurrences_of(&SeriesSource { start_at: row.start_at, end_at: row.end_at, recurrence: Some(&parsed_rule), exceptions: &parsed_exceptions }, None)?;
        moves = placed
            .iter()
            .filter_map(|o| {
                let old = was.iter().find(|w| w.original_date == o.original_date)?;
                (!old.cancelled && o.state != "cancelled" && (old.start != o.start || old.end != o.end)).then(|| Move { was: old.clone(), now: o.clone() })
            })
            .collect();
        if moves.is_empty() {
            return Ok(kept(ctx, answer_of(ctx, db, place, origin, &row, &row.id).await?));
        }
        if self_service(ctx) {
            refuse_past_cut_off(&cal.data, moves.iter().map(|m| m.was.start).min().unwrap_or(i64::MAX), now, "moved")?;
        }
        let keeps = keeps_time(ctx, "series");
        let times: Vec<Occurrence> = moves.iter().map(|m| m.now.clone()).collect();
        let first = times.iter().map(|o| o.start).min().unwrap_or(i64::MAX);
        let last = times.iter().map(|o| o.end).max().unwrap_or(i64::MIN);
        let setting = by_hand_for(ctx, &setting_of(ctx, db, place, &cal.id, &cal.data, first, last, now, std::slice::from_ref(&row.id)).await?);
        let spans: Vec<Span> = times.iter().map(|o| Span { start: o.start, end: o.end }).collect();
        slot_teams(ctx, &cal, &setting, std::slice::from_ref(&team), &spans, row.seats, path, &keeps)?;
        let live: Vec<&Occurrence> = placed.iter().filter(|o| o.state != "cancelled").collect();
        let clashing: Vec<String> = moves
            .iter()
            .filter(|m| !fits(&setting, &team, m.now.start, m.now.end, row.seats, FitOptions::default()).ok || live.iter().any(|o| o.original_date != m.now.original_date && o.start < m.now.end && m.now.start < o.end))
            .map(|m| m.now.original_date.clone().unwrap_or_default())
            .collect();
        if !clashing.is_empty() {
            let head = match series_starts_at {
                Some(time) => format!("These dates clash at {time}"),
                None => "These dates clash at their new times".into(),
            };
            return Err(invalid(path, format!("{head}: {}.{keeps}", clashing.join(", "))).into());
        }
        refuse_double_booking(ctx, db, place, &cal.id, &row.contact_id, &times, std::slice::from_ref(&row.id), path, taken_on_move(ctx, &cal, path, &keeps)).await?;
        next = row.clone();
        next.set_recurrence(next_rule);
        next.set_exceptions(exceptions);
        let span = series_span(&placed, row.start_at, row.end_at);
        next.start_at = span.start_at;
        next.end_at = span.end_at;
        next.series_end_at = span.series_end_at;
    } else if let Some(date) = occurrence_date {
        let start_at = start_of(&input, &zone)?;
        let (start, path) = (start_at.at, start_at.path);
        let old = named_occurrence(&row, date)?;
        if old.state == "cancelled" {
            return Err(invalid("occurrenceDate", format!("The occurrence on {date} is cancelled.")).into());
        }
        let end = start + (old.end - old.start);
        let keeps = keeps_time(ctx, "occurrence");
        let setting = by_hand_for(ctx, &setting_of(ctx, db, place, &cal.id, &cal.data, start, end, now, std::slice::from_ref(&row.id)).await?);
        slot_teams(ctx, &cal, &setting, std::slice::from_ref(&team), &[Span { start, end }], row.seats, path, &keeps)?;
        let fit = fits(&setting, &team, start, end, row.seats, FitOptions::default());
        if !fit.ok {
            return Err(refused(&setting, &fit, start, end, path, &keeps).into());
        }
        let source = SeriesSource { start_at: row.start_at, end_at: row.end_at, recurrence: row.recurrence.as_ref(), exceptions: &row.exceptions };
        let others: Vec<Occurrence> = occurrences_of(&source, None)?.into_iter().filter(|o| o.original_date.as_deref() != Some(date) && o.state != "cancelled").collect();
        if others.iter().any(|o| o.start < end && start < o.end) {
            return Err(invalid(path, format!("That time is taken by another occurrence of this series.{keeps}")).into());
        }
        refuse_double_booking(ctx, db, place, &cal.id, &row.contact_id, &[Occurrence { original_date: None, state: "booked", start, end }], std::slice::from_ref(&row.id), path, taken_on_move(ctx, &cal, path, &keeps)).await?;
        let exceptions = with_entry(
            &row.exceptions_raw,
            date,
            &Entry { state: Some("moved"), start: Some(json!(iso_ms(start))), end: Some(json!(iso_ms(end))), status: None, reschedules: Some(old.reschedules + 1) },
        );
        let parsed_exceptions = SeriesException::list(&exceptions);
        let occurrences = occurrences_of(&SeriesSource { start_at: row.start_at, end_at: row.end_at, recurrence: row.recurrence.as_ref(), exceptions: &parsed_exceptions }, None)?;
        moves = occurrences.iter().filter(|o| o.original_date.as_deref() == Some(date)).map(|o| Move { was: old.clone(), now: o.clone() }).collect();
        next = row.clone();
        next.set_exceptions(exceptions);
        let span = series_span(&occurrences, row.start_at, row.end_at);
        next.start_at = span.start_at;
        next.end_at = span.end_at;
        next.series_end_at = span.series_end_at;
    } else {
        let start_at = start_of(&input, &zone)?;
        let (start, path) = (start_at.at, start_at.path);
        let end = start + (row.end_at - row.start_at);
        let zone = kept_zone(ctx, &row, zone.clone());
        if start == row.start_at && zone == row.time_zone {
            return Ok(kept(ctx, answer_of(ctx, db, place, origin, &row, &row.id).await?));
        }
        let keeps = keeps_time(ctx, "booking");
        let setting = by_hand_for(ctx, &setting_of(ctx, db, place, &cal.id, &cal.data, start, end, now, std::slice::from_ref(&row.id)).await?);
        slot_teams(ctx, &cal, &setting, std::slice::from_ref(&team), &[Span { start, end }], row.seats, path, &keeps)?;
        let fit = fits(&setting, &team, start, end, row.seats, FitOptions::default());
        if !fit.ok {
            return Err(refused(&setting, &fit, start, end, path, &keeps).into());
        }
        refuse_double_booking(ctx, db, place, &cal.id, &row.contact_id, &[Occurrence { original_date: None, state: "booked", start, end }], std::slice::from_ref(&row.id), path, taken_on_move(ctx, &cal, path, &keeps)).await?;
        moves = occurrences_read(&row.occurrence_source(), None)?.into_iter().take(1).map(|was| Move { was, now: Occurrence { original_date: None, state: "booked", start, end } }).collect();
        next = row.clone();
        next.start_at = start;
        next.end_at = end;
        next.time_zone = zone.clone();
    }
    next.reschedules = Some(row.reschedules.unwrap_or(0) + 1);
    let has_reminders = cal.data.get("reminders").and_then(Value::as_array).is_some_and(|r| !r.is_empty());
    let who = if has_reminders { recipient_of(ctx, &row.contact_id, None, None).await? } else { Recipient { first_name: String::new(), zone: None } };
    let reading_zone = if has_reminders { zone_for_contact(db, place, &source_of(&row), &next.time_zone, &row.contact_id, &cal.data, now).await? } else { next.time_zone.clone() };
    let manage = visit_manage_link(db, place, &row).await?;
    let locale = place_locale(db, place).await?;
    let now_times: Vec<Occurrence> = moves.iter().map(|m| m.now.clone()).collect();
    let fresh = reminders_for(
        &cal.data,
        &now_times,
        &next.time_zone,
        &ReminderContext {
            first_name: &who.first_name,
            recipient_zone: who.zone.as_deref(),
            reading_zone: &reading_zone,
            location: str_of(&next.location, "kind").unwrap_or(""),
            link: &page_link(cal.slug.as_deref().unwrap_or("")),
            manage_link: Some(&manage),
            locale: locale.as_deref(),
            now,
        },
    );
    let was_starts: Vec<i64> = moves.iter().map(|m| m.was.start).collect();
    let mut reminders = remove_reminders(&row.reminder_list(), if row.recurrence.is_some() { Some(&was_starts) } else { None }, "The booking moved.");
    reminders.extend(fresh);
    next.reminders = Value::Array(reminders);
    let notice = if !tells_changes(&cal.data, "moved") {
        Vec::new()
    } else {
        let items: Vec<Value> = moves.iter().map(|m| json!({ "date": m.now.original_date, "start": iso_ms(m.now.start), "previousStart": iso_ms(m.was.start) })).collect();
        let mut n = json!({ "kind": "moved", "items": items });
        if row.recurrence.is_some() && scope == "all" {
            set(&mut n, "whole", json!(true));
        }
        vec![n]
    };
    next.notices = Value::Array(with_notices(&row.notices, notice, now));
    let saved = update_booking(db, place, &next, ctx.now()).await?;
    log_booking(ctx, Some(&before), &saved)?;
    recheck_clashes_elsewhere(ctx, db, place, &timed(&row), ctx.now()).await?;
    let lead = moves.iter().fold(None::<&Move>, |m, o| match m {
        None => Some(o),
        Some(m) if o.was.start < m.was.start => Some(o),
        keep => keep,
    });
    let told: Vec<(Option<String>, i64, i64, i64)> = if row.recurrence.is_some() && scope == "all" {
        vec![(None, lead.map_or(saved.row.start_at, |l| l.now.start), lead.map_or(saved.row.end_at, |l| l.now.end), lead.map_or(row.start_at, |l| l.was.start))]
    } else {
        moves.iter().map(|m| (m.now.original_date.clone(), m.now.start, m.now.end, m.was.start)).collect()
    };
    for (i, (date, start, end, previous_start)) in told.iter().enumerate() {
        moved_event(ctx, &row, &saved.row, &cal.data, &Moved { date: date.as_deref(), start: *start, end: *end, previous_start: *previous_start }, proven_by, if i == 0 { told.len() } else { 0 }).await?;
    }
    let notes = notes_of(db, place, std::slice::from_ref(&row.id)).await?;
    let out = with_opportunities(ctx, db, place, vec![saved.row.clone()]).await?.into_iter().next().unwrap_or_else(|| saved.row.clone());
    let mut answer = booking_out_at(origin, &out, notes_for(&notes, &row.id));
    set(&mut answer, "occurrences", Value::Array(occurrences_out(&saved.row)?));
    Ok(answer)
}

async fn cancel(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let out = cancel_booking(input, &ctx).await?;
    Ok(visitor_answer(&ctx, out))
}

async fn cancel_booking(input: Value, ctx: &Ctx) -> Result<Value, Error> {
    let origin = crate::tools::common::booking_origin(ctx).await?;
    let origin = origin.as_deref();
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let place = &place;
    let id = str_of(&input, "id").unwrap_or("").to_owned();
    let occurrence_date = str_of(&input, "occurrenceDate");
    let scope = str_of(&input, "scope").unwrap_or(if occurrence_date.is_none() { "all" } else { "this" });
    let reason = str_of(&input, "reason");
    take_under_contact(db, place, &id, true).await?;
    let found = if is_visitor(ctx) { token_booking(db, place, &id, str_of(&input, "token")).await? } else { visible_booking(ctx, db, place, &id, true).await? };
    let visit = visit_rows(db, place, &found.row).await?;
    let on = if scope == "all" { None } else { occurrence_date };
    if visit.is_none() {
        within_self_service(ctx, db, place, &found.row, ctx.now(), "cancelled", on).await?;
    }
    let before = found;
    let row = before.row.clone();
    let mut asked = Map::new();
    asked.insert("id".into(), json!(id));
    if let Some(date) = occurrence_date {
        asked.insert("occurrenceDate".into(), json!(date));
    }
    if let Some(s) = str_of(&input, "scope") {
        asked.insert("scope".into(), json!(s));
    }
    let proven_by = if ctx.tenant.principal.kind == PrincipalKind::LiveAiAgent && (row.status != "cancelled" || visit.is_some()) {
        require_verified(ctx, Some(&row.contact_id), row.made_by_agent.as_deref(), Some(row.created_at), str_of(&input, "code"), json!({ "tool": "calendars.bookings.cancel", "input": Value::Object(asked) })).await?
    } else {
        None
    };
    let named = match occurrence_date {
        None => None,
        Some(date) => Some(named_occurrence(&row, date)?),
    };
    if scope != "all" && row.recurrence.is_none() {
        return Err(invalid("scope", "Only a series has occurrences to choose among.").into());
    }
    if scope != "all" && named.is_none() {
        return Err(invalid("occurrenceDate", "Name the occurrence the cancel starts at with occurrenceDate.").into());
    }
    if let Some(visit) = &visit {
        return cancel_visit(ctx, db, place, origin, &row, visit, reason, proven_by).await;
    }
    if row.status == "cancelled" || (scope == "this" && named.as_ref().is_some_and(|n| n.cancelled)) {
        return Ok(kept(ctx, answer_of(ctx, db, place, origin, &row, &row.id).await?));
    }
    let mut next: BookingRow;
    let gone: Vec<OccurrenceRead>;
    match (&named, &row.recurrence) {
        (Some(named), _) if scope == "this" => {
            let exceptions = with_entry(&row.exceptions_raw, named.original_date.as_deref().unwrap_or(""), &Entry { status: Some(None), ..Entry::placed("cancelled") });
            gone = vec![named.clone()];
            next = row.clone();
            next.set_exceptions(exceptions);
            next.reminders = Value::Array(remove_reminders(&row.reminder_list(), Some(&[named.start]), "The occurrence was cancelled."));
        }
        (Some(named), Some(_)) if scope == "following" && named.index > 1 => {
            let from = named.original_date.clone().unwrap_or_default();
            gone = occurrences_read(&row.occurrence_source(), None)?.into_iter().filter(|o| o.original_date.clone().unwrap_or_default() >= from && !o.cancelled).collect();
            if gone.is_empty() {
                return Ok(kept(ctx, answer_of(ctx, db, place, origin, &row, &row.id).await?));
            }
            next = series_cut_before(&row, &row.recurrence_raw, &from)?;
            let starts: Vec<i64> = gone.iter().map(|o| o.start).collect();
            next.reminders = Value::Array(remove_reminders(&row.reminder_list(), Some(&starts), "The occurrence was cancelled."));
        }
        _ => {
            gone = occurrences_read(&row.occurrence_source(), None)?.into_iter().filter(|o| !o.cancelled && (row.recurrence.is_none() || o.end > ctx.now())).collect();
            if row.status == "held" {
                close_checkout(ctx, row.visit_id.as_deref().unwrap_or(&row.id), CLOSE_CHECKOUT).await?;
            }
            next = row.clone();
            next.status = "cancelled".into();
            next.cancelled_at = Some(ctx.now());
            next.hold_expires_at = None;
            next.reminders = Value::Array(remove_reminders(&row.reminder_list(), None, "The booking was cancelled."));
            next.payment = cancel_payments(ctx, db, place, std::slice::from_ref(&row)).await?.remove(&row.id).unwrap_or_else(|| row.payment.clone());
        }
    }
    let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let notice = if !tells_changes(&cal.data, "cancelled") {
        Vec::new()
    } else {
        let items: Vec<Value> = gone.iter().map(|o| json!({ "date": o.original_date, "start": null, "previousStart": iso_ms(o.start) })).collect();
        let mut n = json!({ "kind": "cancelled", "items": items });
        if row.recurrence.is_some() && next.status == "cancelled" {
            set(&mut n, "whole", json!(true));
        }
        vec![n]
    };
    next.notices = Value::Array(with_notices(&row.notices, notice, ctx.now()));
    let saved = update_booking(db, place, &next, ctx.now()).await?;
    log_booking(ctx, Some(&before), &saved)?;
    recheck_clashes_elsewhere(ctx, db, place, &timed(&row), ctx.now()).await?;
    let told: Vec<(Option<String>, i64)> = if next.status == "cancelled" { vec![(None, row.start_at)] } else { gone.iter().map(|o| (o.original_date.clone(), o.start)).collect() };
    for (i, (date, start)) in told.iter().enumerate() {
        cancelled_event(ctx, &row, &cal.data, date.as_deref(), *start, reason, proven_by, if i == 0 { told.len() } else { 0 }).await?;
    }
    let notes = notes_of(db, place, std::slice::from_ref(&row.id)).await?;
    let out = with_opportunities(ctx, db, place, vec![saved.row.clone()]).await?.into_iter().next().unwrap_or_else(|| saved.row.clone());
    let mut answer = booking_out_at(origin, &out, notes_for(&notes, &row.id));
    set(&mut answer, "occurrences", Value::Array(occurrences_out(&saved.row)?));
    Ok(answer)
}

async fn rebook(ctx: &Ctx, db: &Db, place: &Place, row: &BookingRow, booked: &[Occurrence]) -> Result<Vec<Value>, Error> {
    let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let mut keys = vec![cal.id.clone()];
    keys.extend(row.user_ids.iter().cloned());
    keys.extend(row.resource_ids.iter().cloned());
    lock_keys(db, &keys).await?;
    let team = Team { user_ids: row.user_ids.clone(), resource_ids: row.resource_ids.clone() };
    if !booked.is_empty() {
        let from = booked.iter().map(|o| o.start).min().unwrap_or(i64::MAX);
        let to = booked.iter().map(|o| o.end).max().unwrap_or(i64::MIN);
        let setting = by_hand_for(ctx, &setting_of(ctx, db, place, &cal.id, &cal.data, from, to, ctx.now(), std::slice::from_ref(&row.id)).await?);
        if booked.iter().any(|o| !fits(&setting, &team, o.start, o.end, row.seats, FitOptions::default()).ok) {
            return Err(invalid("status", "That time is taken now, so the booking cannot be booked again; book another time.").into());
        }
        refuse_double_booking(ctx, db, place, &cal.id, &row.contact_id, booked, std::slice::from_ref(&row.id), "status", None).await?;
    }
    let has_reminders = cal.data.get("reminders").and_then(Value::as_array).is_some_and(|r| !r.is_empty());
    let who = if has_reminders { recipient_of(ctx, &row.contact_id, None, None).await? } else { Recipient { first_name: String::new(), zone: None } };
    let reading_zone = if has_reminders { row_zone_for_contact(db, place, row, &cal.data, ctx.now()).await? } else { row.time_zone.clone() };
    let manage = visit_manage_link(db, place, row).await?;
    let locale = place_locale(db, place).await?;
    Ok(reminders_for(
        &cal.data,
        booked,
        &row.time_zone,
        &ReminderContext {
            first_name: &who.first_name,
            recipient_zone: who.zone.as_deref(),
            reading_zone: &reading_zone,
            location: str_of(&row.location, "kind").unwrap_or(""),
            link: &page_link(cal.slug.as_deref().unwrap_or("")),
            manage_link: Some(&manage),
            locale: locale.as_deref(),
            now: ctx.now(),
        },
    ))
}

fn source_of_row(row: &BookingRow) -> SeriesSource<'_> {
    SeriesSource { start_at: row.start_at, end_at: row.end_at, recurrence: row.recurrence.as_ref(), exceptions: &row.exceptions }
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let origin = crate::tools::common::booking_origin(&ctx).await?;
    let origin = origin.as_deref();
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let place = &place;
    let ctx = &ctx;
    let id = str_of(&input, "id").unwrap_or("").to_owned();
    let linking = str_of(&input, "opportunityId").map(str::to_owned);
    let partner_first = match &linking {
        Some(o) => opportunity_locked_first(db, place, &id, o).await?,
        None => false,
    };
    if let (Some(o), true) = (&linking, partner_first) {
        lock_records(db, place, std::slice::from_ref(o)).await?;
    }
    let before = visible_booking(ctx, db, place, &id, true).await?;
    if let (Some(o), false) = (&linking, partner_first) {
        lock_records(db, place, std::slice::from_ref(o)).await?;
    }
    let row = before.row.clone();
    let mut next = row.clone();
    let named = match str_of(&input, "occurrenceDate") {
        None => None,
        Some(date) => Some(named_occurrence(&row, date)?),
    };
    let answer = |out: &BookingRow, note_ids: &[String]| -> Result<Value, Error> {
        let whole = booking_out_at(origin, out, note_ids);
        let occurrence = match &named {
            None => None,
            Some(n) => occurrence_of(&out.occurrence_source(), n.original_date.as_deref())?,
        };
        Ok(match occurrence {
            None => whole,
            Some(o) => occurrence_out(&whole, &o),
        })
    };
    let scope = str_of(&input, "scope").unwrap_or(if named.is_none() { "all" } else { "this" });
    if row.recurrence.is_some() && scope != "all" && named.is_none() {
        return Err(invalid("occurrenceDate", "Name the occurrence the change starts at with occurrenceDate, or use the scope \"all\" for the whole series.").into());
    }
    let mut confirm_held = false;
    let asked_status = str_of(&input, "status");
    if let Some(asked) = asked_status {
        let custom: Vec<String> = list_objects(db, place, kinds::STATUS, Some(false), None).await?.iter().map(|s| s.str("name").unwrap_or("").to_owned()).collect();
        let mut allowed: Vec<String> = SETTABLE_STATUSES.iter().map(|s| (*s).to_owned()).collect();
        allowed.extend(custom);
        let Some(status) = allowed.iter().find(|s| to_lower(s) == to_lower(asked)).cloned() else {
            return Err(invalid("status", format!("\"{asked}\" is not a status here. Use one of: {}.", allowed.join(", "))).into());
        };
        let series_statuses = SERIES_STATUSES.join(" or ");
        if row.recurrence.is_none() || scope == "all" {
            if row.recurrence.is_some() && !SERIES_STATUSES.contains(&status.as_str()) {
                return Err(invalid("status", format!("A series takes \"{status}\" one appointment at a time: name the occurrence with occurrenceDate. The whole series takes {series_statuses}.")).into());
            }
            next.status = status.clone();
            if row.recurrence.is_some() {
                for e in &row.exceptions {
                    if e.status.as_deref().is_some_and(|s| SERIES_STATUSES.contains(&s)) {
                        let exceptions = with_entry(&next.exceptions_raw, &e.original_date, &Entry { status: Some(None), ..Default::default() });
                        next.set_exceptions(exceptions);
                    }
                }
            }
            if row.status == "cancelled" && to_lower(&status) != "cancelled" {
                next.cancelled_at = None;
                let booked: Vec<Occurrence> = occurrences_of(&source_of_row(&row), None)?.into_iter().filter(|o| o.state == "booked").collect();
                let mut reminders = row.reminder_list();
                reminders.extend(rebook(ctx, db, place, &row, &booked).await?);
                next.reminders = Value::Array(reminders);
            } else if row.status == "held" {
                let held: Vec<Occurrence> = occurrences_of(&source_of_row(&row), None)?.into_iter().filter(|o| o.state != "cancelled").collect();
                rebook(ctx, db, place, &row, &held).await?;
                next.hold_expires_at = None;
                next.reminders = Value::Array(drop_passed(&row.reminder_list(), ctx.now(), "Dropped: its time had passed when the appointment was booked."));
                confirm_held = true;
            }
        } else if let Some(named) = &named {
            if row.status == "cancelled" {
                return Err(invalid("id", "This series is cancelled: set its status without occurrenceDate to book it again.").into());
            }
            if row.status == "held" {
                return Err(invalid("id", "This series is held until it is paid, so its occurrences have no status of their own yet.").into());
            }
            let on = named.original_date.clone().unwrap_or_default();
            let targets: Vec<OccurrenceRead> = if scope == "following" {
                if !SERIES_STATUSES.contains(&status.as_str()) {
                    return Err(invalid("status", format!("This and every later occurrence take {series_statuses} only: set \"{status}\" on one occurrence at a time.")).into());
                }
                occurrences_read(&row.occurrence_source(), None)?.into_iter().filter(|o| o.index >= named.index && SERIES_STATUSES.contains(&o.status.as_str())).collect()
            } else {
                if named.cancelled && !SERIES_STATUSES.contains(&status.as_str()) {
                    return Err(invalid("occurrenceDate", format!("The occurrence on {on} is cancelled: set it to booked to book it again.")).into());
                }
                if OUTCOME_STATUSES.contains(&status.as_str()) && named.start > ctx.now() {
                    return Err(invalid("status", format!("The occurrence on {on} has not started yet, so it cannot be marked {status}.")).into());
                }
                vec![named.clone()]
            };
            for o in &targets {
                let own = if status == series_status_at(&row.status, o.index) { None } else { Some(status.clone()) };
                let entry = if o.cancelled { Entry { status: Some(own), ..Entry::placed("kept") } } else { Entry { status: Some(own), ..Default::default() } };
                let exceptions = with_entry(&next.exceptions_raw, o.original_date.as_deref().unwrap_or(""), &entry);
                next.set_exceptions(exceptions);
            }
            if named.cancelled && scope == "this" {
                let again: Vec<Occurrence> = occurrences_of(&source_of_row(&next), None)?.into_iter().filter(|o| o.original_date == named.original_date).collect();
                let mut reminders = row.reminder_list();
                reminders.extend(rebook(ctx, db, place, &row, &again).await?);
                next.reminders = Value::Array(reminders);
            }
        }
    }
    if asked_status.is_some() {
        if row.recurrence.is_none() {
            if next.status != row.status && OUTCOME_STATUSES.contains(&next.status.as_str()) {
                next.reminders = Value::Array(remove_reminders(&next.reminder_list(), None, &format!("The appointment was marked {}.", next.status)));
            }
        } else {
            let was: Vec<(Option<String>, String)> = occurrences_read(&row.occurrence_source(), None)?.into_iter().map(|o| (o.original_date, o.status)).collect();
            for o in occurrences_read(&next.occurrence_source(), None)? {
                let before_status = was.iter().find(|(d, _)| *d == o.original_date).map(|(_, s)| s.as_str());
                if before_status != Some(o.status.as_str()) && OUTCOME_STATUSES.contains(&o.status.as_str()) {
                    next.reminders = Value::Array(remove_reminders(&next.reminder_list(), Some(&[o.start]), &format!("The appointment was marked {}.", o.status)));
                }
            }
            let notices = keep_occurrence_follow_ups(db, place, &row, &next, ctx.now()).await?;
            if !notices.is_null() {
                next.notices = notices;
            }
        }
    }
    if let Some(Value::Object(answers)) = input.get("answers") {
        let mut merged = row.answers.as_object().cloned().unwrap_or_default();
        for (k, v) in answers {
            merged.insert(k.clone(), v.clone());
        }
        next.answers = Value::Object(merged);
    }
    if let Some(title) = input.get("title") {
        next.title = title.as_str().map(str::to_owned);
    }
    let same = next.status == row.status && same_value(&next.exceptions_raw, &row.exceptions_raw) && same_value(&next.answers, &row.answers) && next.title == row.title;
    let linked = with_opportunities(ctx, db, place, vec![row.clone()]).await?.into_iter().next();
    let asked_opportunity = input.get("opportunityId");
    let opportunity_moves = match asked_opportunity {
        None => false,
        Some(v) => v.as_str() != linked.as_ref().and_then(|l| l.opportunity_id.as_deref()),
    };
    if same && !opportunity_moves {
        let notes = notes_of(db, place, std::slice::from_ref(&row.id)).await?;
        return Ok(kept(ctx, answer(linked.as_ref().unwrap_or(&row), notes_for(&notes, &row.id))?));
    }
    if opportunity_moves {
        link_opportunity(ctx, db, place, &row.id, &row.contact_id, asked_opportunity.and_then(Value::as_str), true).await?;
    }
    if same {
        let notes = notes_of(db, place, std::slice::from_ref(&row.id)).await?;
        let out = with_opportunities(ctx, db, place, vec![row.clone()]).await?.into_iter().next().unwrap_or_else(|| row.clone());
        return answer(&out, notes_for(&notes, &row.id));
    }
    let saved = update_booking(db, place, &next, ctx.now()).await?;
    log_booking(ctx, Some(&before), &saved)?;
    if confirm_held {
        plan_confirmation(db, &row.id).await?;
    }
    if next.status != row.status {
        keep_follow_up(db, place, &saved.row, ctx.now()).await?;
    }
    let status_changed = |from: &str, to: &str, date: Option<&str>, start: i64| {
        raise(
            ctx,
            "calendars.booking.status-changed",
            &row.id,
            json!({ "bookingId": row.id, "calendarId": row.calendar_id, "contactId": row.contact_id, "from": from, "to": to, "status": to, "occurrenceDate": date, "start": iso_ms(start) }),
        );
    };
    if next.status != row.status {
        status_changed(&row.status, &next.status, None, saved.row.start_at);
    } else {
        let was: Vec<(Option<String>, String)> = occurrences_read(&row.occurrence_source(), None)?.into_iter().map(|o| (o.original_date, o.status)).collect();
        for o in occurrences_read(&saved.row.occurrence_source(), None)? {
            if let Some((_, from)) = was.iter().find(|(d, _)| *d == o.original_date) {
                if *from != o.status {
                    status_changed(from, &o.status, o.original_date.as_deref(), o.start);
                }
            }
        }
    }
    let notes = notes_of(db, place, std::slice::from_ref(&row.id)).await?;
    let out = with_opportunities(ctx, db, place, vec![saved.row.clone()]).await?.into_iter().next().unwrap_or_else(|| saved.row.clone());
    answer(&out, notes_for(&notes, &row.id))
}

async fn contacts_named(ctx: &Ctx, db: &Db, place: &Place, words: &str) -> Result<Vec<String>, Error> {
    if is_visitor(ctx) {
        return Ok(Vec::new());
    }
    let found: Result<Vec<String>, Error> = async {
        let env = filter_env(db, place, "contact", Reader::Context(ctx), FilterEnvOptions::default()).await?;
        let filter = json!({ "any": [{ "field": "firstName", "op": "contains", "value": words }, { "field": "lastName", "op": "contains", "value": words }] });
        let result = query_records(db, &env, &ctx.visibility, &QueryOptions { filter: Some(&filter), limit: Some(1000), uncounted: true, ..Default::default() }).await?;
        Ok(result.ids)
    }
    .await;
    match found {
        Err(Error::Tool(e)) if e.code == ErrorCode::InvalidInput => Ok(Vec::new()),
        other => other,
    }
}

#[derive(Clone)]
struct ListItem {
    row: BookingRow,
    occurrence: Option<OccurrenceRead>,
    at: i64,
    date: Option<String>,
}

#[derive(Clone)]
struct After {
    at: i64,
    id: String,
    date: Option<String>,
}

fn cursor_offset(date: Option<&str>) -> i64 {
    date.map_or(0, |d| d.replace('-', "").parse::<i64>().unwrap_or(0))
}

fn cursor_date(offset: i64) -> Option<String> {
    let digits = offset.to_string();
    if offset == 0 || digits.len() != 8 || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(format!("{}-{}-{}", &digits[0..4], &digits[4..6], &digits[6..8]))
}

fn compare_items(a: (i64, &str, Option<&str>), b: (i64, &str, Option<&str>)) -> std::cmp::Ordering {
    a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)).then_with(|| a.2.unwrap_or("").cmp(b.2.unwrap_or("")))
}

fn key_of(item: &ListItem) -> (i64, &str, Option<&str>) {
    (item.at, item.row.id.as_str(), item.date.as_deref())
}

struct Page {
    after: Option<(i64, String)>,
    limit: i64,
    desc: bool,
}

fn list_strings(input: &Value, key: &str) -> Vec<String> {
    strings_of(input.get(key))
}

async fn list_rows(db: &Db, place: &Place, input: &Value, contact_ids: Option<&[String]>, kind: &str, zone: &str, page: Option<&Page>) -> Result<Vec<BookingRow>, Error> {
    let mut wheres: Vec<String> = vec!["sub_account_id = $1".into(), "account_id = $2".into(), NOT_TRASHED.into()];
    let mut values: Vec<Param> = vec![text(&place.sub_account_id), text(&place.account_id)];
    fn add(wheres: &mut Vec<String>, values: &mut Vec<Param>, sql: &str, value: Param) {
        values.push(value);
        wheres.push(sql.replacen("$?", &format!("${}", values.len()), 1));
    }
    let last_end = "coalesce(series_end_at, CASE WHEN recurrence IS NULL THEN end_at ELSE 'infinity'::timestamptz END)";
    let series = kind == "series";
    if kind == "single" {
        wheres.push("recurrence IS NULL".into());
    }
    if series {
        wheres.push("recurrence IS NOT NULL".into());
    }
    let filter = str_of(input, "filter");
    if filter == Some("upcoming") {
        wheres.push("status <> 'cancelled'".into());
        wheres.push(format!("{last_end} > now()"));
    }
    if filter == Some("cancelled") && !series {
        wheres.push("status = 'cancelled'".into());
    }
    let since = str_of(input, "from").map(|from| resolve_local(from, "00:00", zone, None).at);
    let until = str_of(input, "to").map(|to| resolve_local(&add_days(to, 1), "00:00", zone, None).at);
    let date_by = str_of(input, "dateBy");
    let view = str_of(input, "view");
    if date_by != Some("booked") && view.is_some() && view != Some("list") {
        if let Some(since) = since {
            add(&mut wheres, &mut values, &format!("{last_end} > $?"), text(&iso_ms(since)));
        }
        if let Some(until) = until {
            add(&mut wheres, &mut values, "start_at < $?", text(&iso_ms(until)));
        }
    } else {
        let column = if date_by == Some("booked") { "created_at" } else { "start_at" };
        if let Some(since) = since {
            if column == "created_at" {
                add(&mut wheres, &mut values, "created_at >= $?", text(&iso_ms(since)));
            } else {
                values.push(text(&iso_ms(since)));
                let n = values.len();
                wheres.push(format!("(start_at >= ${n} OR (recurrence IS NOT NULL AND {last_end} > ${n}))"));
            }
        }
        if let Some(until) = until {
            add(&mut wheres, &mut values, &format!("{column} < $?"), text(&iso_ms(until)));
        }
    }
    let calendar_ids = list_strings(input, "calendarIds");
    if !calendar_ids.is_empty() {
        add(&mut wheres, &mut values, "calendar_id = ANY ($?::uuid[])", Param::array(&calendar_ids));
    }
    let user_ids = list_strings(input, "userIds");
    if !user_ids.is_empty() {
        add(&mut wheres, &mut values, "user_ids && $?::uuid[]", Param::array(&user_ids));
    }
    if let Some(contact_id) = str_of(input, "contactId") {
        add(&mut wheres, &mut values, "contact_id = $?", text(contact_id));
    }
    if let Some(opportunity_id) = str_of(input, "opportunityId") {
        values.push(text(opportunity_id));
        let at = format!("${}::uuid", values.len());
        wheres.push(format!(
            "EXISTS (SELECT 1 FROM record_links l WHERE l.sub_account_id = bookings.sub_account_id AND l.account_id = bookings.account_id AND l.deleted_at IS NULL
         AND ((l.from_id = bookings.id AND l.to_id = {at}) OR (l.to_id = bookings.id AND l.from_id = {at})))"
        ));
    }
    if let (Some(status), false) = (str_of(input, "status"), series) {
        add(&mut wheres, &mut values, "lower(status) = lower($?)", text(status));
    }
    if let Some(search) = str_of(input, "search") {
        let mut escaped = String::new();
        for c in search.chars() {
            if matches!(c, '\\' | '%' | '_') {
                escaped.push('\\');
            }
            escaped.push(c);
        }
        values.push(text(&format!("%{escaped}%")));
        values.push(Param::array(contact_ids.unwrap_or(&[])));
        let n = values.len();
        wheres.push(format!("(title ILIKE ${} OR contact_id = ANY (${n}::uuid[]))", n - 1));
    }
    let desc = page.is_some_and(|p| p.desc);
    if let Some((at, id)) = page.and_then(|p| p.after.as_ref()) {
        values.push(text(&iso_ms(*at)));
        values.push(text(id));
        let n = values.len();
        wheres.push(format!("(start_at, id) {} (${}, ${n}::uuid)", if desc { "<" } else { ">" }, n - 1));
    }
    let order = if desc { "start_at DESC, id DESC" } else { "start_at, id" };
    let limit = page.map_or(5000, |p| p.limit);
    let found = rows(db, &format!("SELECT {BOOKING_COLUMNS} FROM bookings WHERE {} ORDER BY {order} LIMIT {limit}", wheres.join(" AND ")), &values).await?;
    Ok(found.iter().map(BookingRow::from_row).collect())
}

#[allow(clippy::too_many_arguments)]
async fn list_items(ctx: &Ctx, db: &Db, place: &Place, input: &Value, contact_ids: Option<&[String]>, zone: &str, after: Option<&After>, limit: usize) -> Result<(Vec<ListItem>, bool), Error> {
    let desc = str_of(input, "sort") == Some("-start");
    let filter = str_of(input, "filter");
    let expand = str_of(input, "expand");
    let per_occurrence = expand == Some("occurrences") || filter == Some("upcoming");
    let mut batch = limit as i64 + 1;
    let mut items: Vec<ListItem> = Vec::new();
    let mut keyset = after.map(|a| (a.at, a.id.clone()));
    loop {
        let found = list_rows(db, place, input, contact_ids, if per_occurrence { "single" } else { "any" }, zone, Some(&Page { after: keyset.clone(), limit: batch, desc })).await?;
        let last = found.last().map(|r| (r.start_at, r.id.clone()));
        let count = found.len() as i64;
        for row in visible_only(ctx, db, place, found).await? {
            if items.len() > limit {
                break;
            }
            let at = row.start_at;
            items.push(ListItem { row, occurrence: None, at, date: None });
        }
        if items.len() > limit || count < batch || last.is_none() {
            break;
        }
        keyset = last;
        batch = 500.min(200.max(limit as i64 * 2));
    }
    if !per_occurrence {
        let more = items.len() > limit;
        items.truncate(limit);
        return Ok((items, more));
    }
    let now = ctx.now();
    let since = str_of(input, "from").map(|from| resolve_local(from, "00:00", zone, None).at);
    let until = str_of(input, "to").map(|to| resolve_local(&add_days(to, 1), "00:00", zone, None).at);
    let date_by = str_of(input, "dateBy");
    let view = str_of(input, "view");
    let status = str_of(input, "status").map(to_lower);
    let grid = date_by != Some("booked") && view.is_some() && view != Some("list");
    let in_days = |o: &OccurrenceRead| -> bool {
        if date_by == Some("booked") {
            return true;
        }
        if grid {
            return since.is_none_or(|s| o.end > s) && until.is_none_or(|u| o.start < u);
        }
        since.is_none_or(|s| o.start >= s) && until.is_none_or(|u| o.start < u)
    };
    let passes = |o: &OccurrenceRead| -> bool {
        in_days(o) && (filter != Some("upcoming") || (!o.cancelled && o.end > now)) && (filter != Some("cancelled") || o.cancelled) && status.as_ref().is_none_or(|s| to_lower(&o.status) == *s)
    };
    let series_rows = visible_only(ctx, db, place, list_rows(db, place, input, contact_ids, "series", zone, None).await?).await?;
    let compare = |a: &ListItem, b: &ListItem| -> std::cmp::Ordering {
        let order = compare_items(key_of(a), key_of(b));
        if desc { order.reverse() } else { order }
    };
    let first_only = filter == Some("upcoming") && expand != Some("occurrences");
    items.sort_by(compare);
    let mut last: Option<ListItem> = items.get(limit).cloned();
    let lower: Option<i64> = {
        let a = if filter == Some("upcoming") { Some(now) } else { None };
        let b = if date_by == Some("booked") { None } else { since };
        match (a, b) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    };
    let upper: Option<i64> = if date_by == Some("booked") { None } else { until };
    let after_key = after.map(|a| (a.at, a.id.as_str(), a.date.as_deref()));
    for row in &series_rows {
        let (from, to) = if first_only {
            (lower, upper)
        } else {
            let low_anchor = if desc { last.as_ref().map(|l| l.at) } else { after.map(|a| a.at) };
            let high_anchor = if desc { after.map(|a| a.at) } else { last.as_ref().map(|l| l.at) };
            let from = match (lower, low_anchor) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
            let to = match (upper, high_anchor) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            (from, to)
        };
        let mut shown: Vec<OccurrenceRead> = occurrences_read(&row.occurrence_source(), Some(Range { from, to }))?.into_iter().filter(|o| passes(o)).collect();
        if first_only {
            shown.sort_by_key(|o| o.start);
            shown.truncate(1);
        }
        for o in shown {
            let item = ListItem { row: row.clone(), at: o.start, date: o.original_date.clone(), occurrence: Some(o) };
            if let Some(after_key) = after_key {
                let order = compare_items(key_of(&item), after_key);
                let signed = if desc { order.reverse() } else { order };
                if signed != std::cmp::Ordering::Greater {
                    continue;
                }
            }
            if let Some(last) = &last {
                if compare(&item, last) != std::cmp::Ordering::Less {
                    continue;
                }
            }
            items.push(item);
        }
        if items.len() > limit + 128 {
            items.sort_by(compare);
            items.truncate(limit + 1);
            last = items.get(limit).cloned();
        }
    }
    items.sort_by(compare);
    let more = items.len() > limit;
    items.truncate(limit);
    Ok((items, more))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let origin = crate::tools::common::booking_origin(&ctx).await?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    if let (Some(from), Some(to)) = (str_of(&input, "from"), str_of(&input, "to")) {
        if madops_base::json::js_cmp(to, from) == std::cmp::Ordering::Less {
            return Err(invalid("to", "The range ends before it starts.").into());
        }
    }
    let zone = match str_of(&input, "timeZone") {
        Some(z) => z.to_owned(),
        None => own_zone(&ctx).await?,
    };
    if let Some(opportunity_id) = str_of(&input, "opportunityId") {
        let opportunity = visible_record(&ctx, &place, opportunity_id, VisibleOptions { lock: false, trash: false }).await?;
        if opportunity.kind != OPPORTUNITY_KIND {
            return Err(not_found().into());
        }
    }
    let key = input_key("calendars.bookings.list", &input);
    let position = read_position(str_of(&input, "cursor"), &key)?;
    let limit = input.get("limit").and_then(Value::as_f64).map_or(50, |l| l as usize);
    let matched = match str_of(&input, "search") {
        None => None,
        Some(words) => Some(contacts_named(&ctx, db, &place, words).await?),
    };
    let after = position.after.as_ref().map(|a| After { at: madops_base::js::date_parse(&a.at).unwrap_or(0), id: a.id.clone(), date: cursor_date(position.offset) });
    let (items, more) = list_items(&ctx, db, &place, &input, matched.as_deref(), &zone, after.as_ref(), limit).await?;
    let page_rows: Vec<BookingRow> = items.iter().map(|i| i.row.clone()).collect();
    let mut ids: Vec<String> = Vec::new();
    for r in &page_rows {
        if !ids.contains(&r.id) {
            ids.push(r.id.clone());
        }
    }
    let notes = notes_of(db, &place, &ids).await?;
    let with_opportunity = with_opportunities(&ctx, db, &place, page_rows).await?;
    let expand = str_of(&input, "expand") == Some("occurrences");
    let bookings: Vec<Value> = items
        .iter()
        .map(|item| {
            let local = local_of(item.at, &zone);
            let row = with_opportunity.iter().rev().find(|r| r.id == item.row.id).unwrap_or(&item.row);
            let whole = booking_out_at(origin.as_deref(), row, notes_for(&notes, &item.row.id));
            let mut out = match &item.occurrence {
                None => whole,
                Some(o) => occurrence_out(&whole, o),
            };
            set(&mut out, "display", json!({ "timeZone": zone, "start": { "date": local.date, "time": local.time, "offset": local.offset } }));
            if expand {
                set(&mut out, "occurrenceDate", json!(item.occurrence.as_ref().and_then(|o| o.original_date.clone())));
            }
            out
        })
        .collect();
    let cursor = match (more, items.last()) {
        (true, Some(last)) => json!(write_list_position(&ListPosition { offset: cursor_offset(last.date.as_deref()), as_of: None, after: Some(ListAfter { at: iso_ms(last.at), id: last.row.id.clone() }), count: None }, &key)),
        _ => Value::Null,
    };
    let user_ids = strings_of(input.get("userIds"));
    let busy: Vec<Value> = if user_ids.is_empty() {
        Vec::new()
    } else {
        let from = match str_of(&input, "from") {
            None => ctx.now() - DAY,
            Some(from) => resolve_local(from, "00:00", &zone, None).at,
        };
        let to = match str_of(&input, "to") {
            None => ctx.now() + 400 * DAY,
            Some(to) => resolve_local(&add_days(to, 1), "00:00", &zone, None).at,
        };
        outside_busy(db, &place, &user_ids, from, to, &[])
            .await?
            .iter()
            .map(|b| json!({ "userId": b.user_ids.first().cloned().unwrap_or_default(), "start": iso_ms(b.start), "end": iso_ms(b.end), "title": null }))
            .collect()
    };
    Ok(json!({ "bookings": bookings, "cursor": cursor, "busy": busy }))
}

const EXPORT_COLUMNS: [&str; 15] = ["id", "calendarId", "contactId", "title", "status", "start", "end", "timeZone", "seats", "userIds", "resourceIds", "source", "reschedules", "createdAt", "cancelledAt"];

async fn export(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    if let (Some(from), Some(to)) = (str_of(&input, "from"), str_of(&input, "to")) {
        if madops_base::json::js_cmp(to, from) == std::cmp::Ordering::Less {
            return Err(invalid("to", "The range ends before it starts.").into());
        }
    }
    if let Some(opportunity_id) = str_of(&input, "opportunityId") {
        let opportunity = visible_record(&ctx, &place, opportunity_id, VisibleOptions { lock: false, trash: false }).await?;
        if opportunity.kind != OPPORTUNITY_KIND {
            return Err(not_found().into());
        }
    }
    let contact_ids = match str_of(&input, "search") {
        None => None,
        Some(words) => Some(contacts_named(&ctx, db, &place, words).await?),
    };
    let zone = str_of(&input, "timeZone").unwrap_or("UTC");
    let found = visible_only(&ctx, db, &place, list_rows(db, &place, &input, contact_ids.as_deref(), "any", zone, None).await?).await?;
    let hidden = hidden_keys(&load_fields(db, &place, Some(BOOKING_KIND), LoadFields::default()).await?, &ctx.visibility);
    let all: Vec<String> = EXPORT_COLUMNS.iter().filter(|c| !hidden.contains(**c)).map(|c| (*c).to_owned()).collect();
    let asked = strings_of(input.get("columns"));
    let columns: Vec<String> = if asked.is_empty() { all.clone() } else { asked };
    for (i, column) in columns.iter().enumerate() {
        if !all.contains(column) {
            return Err(invalid(format!("columns.{i}"), format!("Unknown column {column}. Use: {}.", all.join(", "))).into());
        }
    }
    let mut held = ExportHolds::default();
    held.fields.insert(BOOKING_KIND.to_owned(), HeldKeys::Keys(columns.clone()));
    let holds = holds_json(&held);
    let csv = csv_file(&columns, &found, |row| {
        let out = booking_out(row, &[]);
        columns.iter().map(|key| csv_cell(out.get(key).unwrap_or(&Value::Null))).collect()
    });
    let id = new_id();
    let by = acting_user(&ctx.tenant);
    let made = insert_object(db, &place, kinds::EXPORT, &id, &json!({ "status": "finished", "count": found.len(), "fileId": null, "by": by, "holds": holds }), None).await?;
    let store = ctx.services.seams().get::<dyn FilePut>()?;
    let name = format!("appointments-{}.csv", &iso_ms(ctx.now())[..10]);
    let file = add_owned_file(
        db,
        &place,
        store.as_ref(),
        OwnedFile {
            owner_kind: kinds::EXPORT,
            owner_id: &id,
            name: &name,
            content_type: "text/csv",
            content: &csv,
            created_by: CreatedBy { kind: ctx.tenant.principal.kind.as_str().to_owned(), id: ctx.tenant.principal.id.clone() },
        },
    )
    .await?;
    let saved = save_object(db, &place, &made, &json!({ "status": "finished", "count": found.len(), "fileId": file.id, "by": by, "holds": holds })).await?;
    log_object(&ctx, None, &saved);
    Ok(json!({ "id": id, "status": "finished", "count": found.len(), "fileId": file.id }))
}

fn amount_micros(v: Option<&Value>) -> Option<f64> {
    v.filter(|v| !v.is_null()).and_then(|m| m.get("amountMicros")).and_then(Value::as_f64)
}

async fn payment_report(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let origin = crate::tools::common::booking_origin(&ctx).await?;
    let origin = origin.as_deref();
    if ctx.via.is_empty() {
        return Err(forbidden("Only Payments reports a booking's payment, inside its own call.", None).into());
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let booking_id = str_of(&input, "bookingId").unwrap_or("").to_owned();
    take_under_contact(db, &place, &booking_id, true).await?;
    let versions = lock_records(db, &place, std::slice::from_ref(&booking_id)).await?;
    let Some(row) = load_booking(db, &place, &booking_id).await? else { return Err(not_found().into()) };
    let before = Versioned { row: row.clone(), version: versions.get(&row.id).copied().unwrap_or(1) };
    let amount = input.get("amount").cloned().unwrap_or(Value::Null);
    let amount_currency = str_of(&amount, "currency").unwrap_or("").to_owned();
    let currency = row
        .total
        .get("currency")
        .and_then(Value::as_str)
        .or_else(|| row.payment.get("due").and_then(|d| d.get("currency")).and_then(Value::as_str))
        .map(str::to_owned);
    if let Some(currency) = &currency {
        if *currency != amount_currency {
            return Err(invalid("amount", format!("The booking is paid in {currency}, not {amount_currency}.")).into());
        }
    }
    let status = str_of(&input, "status").unwrap_or("").to_owned();
    let payment_id = str_of(&input, "paymentId").map(str::to_owned);
    let checkout_id = str_of(&input, "checkoutId").unwrap_or("").to_owned();
    let event = |kind: &str, booked: bool| {
        raise(&ctx, kind, &row.id, json!({ "bookingId": row.id, "checkoutId": checkout_id, "paymentId": payment_id, "status": status, "booked": booked }));
    };
    let payment_ids = strings_of(row.payment.get("paymentIds"));
    if status == "failed" || (status == "paid" && payment_id.as_ref().is_some_and(|p| payment_ids.contains(p))) {
        let mut out = booking_out_at(origin, &row, &[]);
        set(&mut out, "refund", Value::Null);
        return Ok(kept(&ctx, out));
    }
    let mut next = row.clone();
    let others: Vec<BookingRow> = rows(
        db,
        &format!("SELECT {BOOKING_COLUMNS} FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND visit_id = $3 AND id <> $3"),
        &[text(&place.sub_account_id), text(&place.account_id), text(&row.id)],
    )
    .await?
    .iter()
    .map(BookingRow::from_row)
    .collect();
    let mut refund = Value::Null;
    let mut paid_after_cancel = false;
    let mut free = true;
    let now = ctx.now();
    if status == "refunded" {
        set(&mut next.payment, "status", json!("refunded"));
        set(&mut next.payment, "refunded", amount.clone());
    } else {
        let paid = amount_micros(row.payment.get("paid")).unwrap_or(0.0) + amount_micros(Some(&amount)).unwrap_or(0.0);
        let total = amount_micros(Some(&row.total)).unwrap_or(paid);
        let mut ids = payment_ids.clone();
        if let Some(p) = &payment_id {
            ids.push(p.clone());
        }
        set(&mut next.payment, "status", json!(if paid >= total { "paid" } else { "part-paid" }));
        set(&mut next.payment, "paymentIds", json!(ids));
        set(&mut next.payment, "paid", money(paid, &amount_currency));
        set(&mut next.payment, "due", if paid >= total { Value::Null } else { money(total - paid, &amount_currency) });
        let everyone: Vec<&BookingRow> = std::iter::once(&row).chain(others.iter()).collect();
        let lapsed: Vec<&&BookingRow> = everyone.iter().filter(|r| r.status == "held" && r.hold_expires_at.is_none_or(|h| h <= now)).collect();
        if !lapsed.is_empty() {
            let mut keys: Vec<String> = Vec::new();
            for r in &everyone {
                keys.push(r.calendar_id.clone());
                keys.extend(r.user_ids.iter().cloned());
                keys.extend(r.resource_ids.iter().cloned());
            }
            lock_keys(db, &keys).await?;
        }
        for r in lapsed {
            if free {
                free = still_free(db, &place, r, now).await?;
            }
        }
        if !free {
            refund = json!({ "reason": if !others.is_empty() { "A time you picked for your visit was taken before your payment arrived, so the visit was not booked." } else { "The time you picked was taken before your payment arrived, so it was not booked." } });
        }
        if row.status == "held" {
            if free {
                next.status = "booked".into();
                next.hold_expires_at = None;
            } else {
                next.status = "cancelled".into();
                next.cancelled_at = Some(now);
                next.hold_expires_at = None;
                next.reminders = Value::Array(remove_reminders(&row.reminder_list(), None, "The time was taken before the payment arrived."));
            }
        } else if row.status == "cancelled" {
            paid_after_cancel = true;
        }
    }
    let saved = update_booking(db, &place, &next, ctx.now()).await?;
    log_booking(&ctx, Some(&before), &saved)?;
    let booked = row.status == "held" && saved.row.status == "booked";
    if status != "paid" || PAID_RAISERS.contains(&ctx.tenant.principal.kind.as_str()) {
        event(&format!("calendars.booking.payment-{status}"), booked);
    } else if booked {
        plan_confirmation(db, &row.id).await?;
    }
    if let (true, Some(paid_id)) = (paid_after_cancel, &payment_id) {
        let cal = get_object(db, &place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
        refund_due(&ctx, &saved.row, &cal.data, &RefundDueCause::PaidAfterCancel(paid_id.clone()));
    }
    for other in &others {
        let other_versions = lock_records(db, &place, std::slice::from_ref(&other.id)).await?;
        let mut follows = other.clone();
        set(&mut follows.payment, "status", saved.row.payment.get("status").cloned().unwrap_or(Value::Null));
        set(&mut follows.payment, "paymentIds", saved.row.payment.get("paymentIds").cloned().unwrap_or(Value::Null));
        if other.status == "held" && status == "paid" && free && saved.row.status == "booked" {
            follows.status = "booked".into();
            follows.hold_expires_at = None;
        }
        if other.status == "held" && !free {
            follows.status = "cancelled".into();
            follows.cancelled_at = Some(now);
            follows.hold_expires_at = None;
            follows.reminders = Value::Array(remove_reminders(&other.reminder_list(), None, "The time was taken before the payment arrived."));
        }
        let changed = update_booking(db, &place, &follows, ctx.now()).await?;
        log_booking(&ctx, Some(&Versioned { row: other.clone(), version: other_versions.get(&other.id).copied().unwrap_or(1) }), &changed)?;
    }
    let mut out = booking_out_at(origin, &saved.row, &[]);
    set(&mut out, "refund", refund);
    Ok(out)
}

async fn payment_takes(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let taken = bookings_taken(db, &place, str_of(&input, "bookingId").unwrap_or(""), true).await?;
    let mut contact_ids: Vec<String> = Vec::new();
    for (_, contact) in &taken {
        if !contact_ids.contains(contact) {
            contact_ids.push(contact.clone());
        }
    }
    contact_ids.sort();
    Ok(json!({ "bookingIds": taken.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>(), "contactIds": contact_ids }))
}

pub fn agent_visitor(may_call: Vec<&'static str>, own_object: bool, token: Arc<dyn Fn(&Value) -> Option<PublicToken> + Send + Sync>) -> Option<VisitorEntry> {
    let mut entry = visitor_entry(token);
    entry.may_call = may_call;
    entry.own_object = own_object;
    Some(entry)
}

pub fn tools() -> Vec<Tool> {
    let page_token: Arc<dyn Fn(&Value) -> Option<PublicToken> + Send + Sync> = Arc::new(visitor_token);
    let service_add_on = madops_base::record::schemas::json_param(z::object([("calendarId", id()), ("addOnIds", z::array(id()).max(50))]));
    let mut create_fields: Vec<(&'static str, z::Schema)> = vec![("calendarId", id()), ("contactId", id().optional()), ("person", person().optional())];
    create_fields.extend(when());
    create_fields.extend([
        ("durationMinutes", z::number().int().positive().max(10_080.0).optional()),
        ("end", instant().optional()),
        ("endLocal", z::object([("date", local_date()), ("time", local_time())]).optional()),
        ("seats", z::number().int().positive().max(10_000.0).default(json!(1))),
        ("guests", z::array(z::object([("name", z::string().max(200)), ("email", email_address())])).max(50).default(json!([]))),
        ("userId", id().optional()),
        ("recurrence", series_input().optional()),
        ("exceptDates", z::array(local_date()).optional()),
        ("services", z::array(z::object([("calendarId", id()), ("addOnIds", z::array(id()).default(json!([])))])).max(10).optional()),
        ("addOnIds", z::array(id()).optional()),
        ("productIds", z::array(id()).optional()),
        ("location", z::object([("kind", z::enumeration(&["video", "phone", "address"])), ("phone", typed_phone().optional())]).optional()),
        ("answers", z::record(z::string(), z::unknown()).optional()),
        ("opportunityId", id().optional().describe("The Opportunity (id from opportunities.list) this appointment is for: the two are linked, and the Opportunity lists it.")),
        ("title", z::string().trim().min(1).max(200).optional().describe("The appointment's own title; without one it reads as the Contact's name.")),
        ("consent", z::platform_field(z::boolean()).optional()),
        ("linkToken", z::platform_field(z::string().max(100)).optional()),
        ("pay", z::platform_field(z::enumeration(&["full", "deposit"])).optional()),
        ("source", z::platform_field(z::enumeration(&["booking-page", "embed"])).optional()),
    ]);
    let booking_token: Arc<dyn Fn(&Value) -> Option<PublicToken> + Send + Sync> = Arc::new(|input: &Value| str_of(input, "token").map(|token| PublicToken { kind: BOOKING_TOKEN.into(), value: token.into() }));
    let mut reschedule_fields: Vec<(&'static str, z::Schema)> = vec![("id", id())];
    reschedule_fields.extend(when());
    reschedule_fields.extend([
        ("occurrenceDate", local_date().optional().describe("For a series: the original local date of the occurrence to move (from calendars.bookings.get).")),
        (
            "scope",
            series_scope()
                .optional()
                .describe("For a series: 'this' occurrence (the default with occurrenceDate), 'following' (it and every later one) or 'all' (every occurrence that has not started, moved as the named one moves)."),
        ),
        ("seriesStartsAt", local_time().optional().describe("For a series: the new local start time of every occurrence, keeping its exceptions.")),
        ("code", proof_secret(z::string().max(20), Some(VERIFY_USE)).optional()),
        ("token", z::string().min(1).max(200).optional()),
    ]);
    let payment_input = z::object([
        ("bookingId", id()),
        ("checkoutId", id()),
        ("paymentId", id().optional()),
        ("status", z::enumeration(&["paid", "failed", "refunded"])),
        ("amount", money_schema()),
    ]);
    let payment_output = booking().extend([("refund", z::object([("reason", z::string())]).nullable())]);
    let takes_input = z::object([("bookingId", id())]);
    let takes_output = z::object([("bookingIds", z::array(id())), ("contactIds", z::array(id()))]);
    let create_output = booking_to_visitor_with_occurrences().extend([
        ("checkout", z::object([("id", id()), ("url", z::string()), ("expiresAt", instant())]).nullable()),
        ("visit", z::array(booking_to_visitor()).default(json!([]))),
    ]);
    vec![
        Tool {
            input: z::object([
                ("calendarId", id()),
                ("from", local_date()),
                ("to", local_date()),
                ("timeZone", time_zone().optional().describe("The booker's time zone, which slots are given in (the Calendar's when absent); a Calendar with a fixed zone always uses its own.")),
                ("durationMinutes", z::coerce_number().int().positive().max(10_080.0).optional()),
                ("seats", z::coerce_number().int().positive().optional()),
                ("userId", id().optional()),
                ("serviceIds", madops_base::record::list_param(id()).optional().describe("Further Calendars booked back to back after this one (a visit): only starts where they all fit are listed.")),
                ("addOnIds", madops_base::record::list_param(id()).optional().describe("Add-ons, which lengthen each slot.")),
                (
                    "serviceAddOns",
                    madops_base::record::list_param(service_add_on)
                        .optional()
                        .describe("A visit's add-ons by service, as calendars.bookings.create's services take them: each lengthens its own service, so one add-on two services share counts once for each it is picked under."),
                ),
                ("linkToken", z::string().max(100).optional()),
            ]),
            output: z::object([("timeZone", z::string()), ("slots", z::array(slot())), ("narrowedBy", hours_narrowed())]),
            visitor: agent_visitor(Vec::new(), false, page_token.clone()),
            handler: handler(slots_list),
            ..defs::calendars_slots_list()
        },
        Tool {
            input: z::object(create_fields),
            output: create_output,
            visitor: agent_visitor(vec!["contacts.upsert", "consent.record", "payments.checkouts.create"], false, page_token),
            handler: handler(create),
            ..defs::calendars_bookings_create()
        },
        Tool {
            input: z::object([("id", id()), ("occurrenceDate", local_date().optional().describe("For a series: the original local date of the one occurrence to read (from its occurrences)."))]),
            output: booking_with_occurrences(),
            handler: handler(get),
            ..defs::calendars_bookings_get()
        },
        Tool {
            input: z::object([
                ("calendarId", id()),
                ("start", instant().optional()),
                ("local", json_param(local_when()).optional()),
                ("timeZone", time_zone().optional()),
                ("durationMinutes", z::coerce_number().int().positive().max(10_080.0).optional()),
                ("seats", z::coerce_number().int().positive().max(10_000.0).default(json!(1))),
                ("userId", id().optional()),
                ("recurrence", json_param(series_input())),
                ("exceptDates", list_param(local_date()).optional()),
            ]),
            output: z::object([("occurrences", z::array(z::object([("originalDate", local_date()), ("start", instant()), ("end", instant()), ("clash", z::boolean())])))]),
            handler: handler(preview),
            ..defs::calendars_bookings_preview()
        },
        Tool {
            input: z::object(reschedule_fields),
            output: booking_to_visitor_with_occurrences(),
            visitor: agent_visitor(Vec::new(), true, booking_token.clone()),
            handler: handler(reschedule),
            ..defs::calendars_bookings_reschedule()
        },
        Tool {
            input: z::object([
                ("id", id()),
                ("occurrenceDate", local_date().optional().describe("For a series: the original local date of the occurrence to cancel (from calendars.bookings.get).")),
                ("scope", series_scope().optional().describe("For a series: 'this' occurrence (the default with occurrenceDate), 'following' (it and every later one) or 'all' (the whole series, the default without occurrenceDate).")),
                ("reason", z::string().max(1000).optional()),
                ("code", proof_secret(z::string().max(20), Some(VERIFY_USE)).optional()),
                ("token", z::string().min(1).max(200).optional()),
            ]),
            output: booking_to_visitor_with_occurrences(),
            visitor: agent_visitor(Vec::new(), true, booking_token),
            handler: handler(cancel),
            ..defs::calendars_bookings_cancel()
        },
        Tool {
            input: z::object([
                ("id", id()),
                ("status", z::string().trim().min(1).max(100).optional()),
                ("answers", z::record(z::string(), z::unknown()).optional()),
                ("opportunityId", id().nullable().optional().describe("The Opportunity (id from opportunities.list) this appointment is for; null unlinks it.")),
                ("title", z::string().trim().min(1).max(200).nullable().optional().describe("The appointment's own title; null: it reads as the Contact's name.")),
                ("occurrenceDate", local_date().optional().describe("For a series: the original local date of the occurrence whose status to set (from calendars.bookings.get). The answer is then that occurrence.")),
                (
                    "scope",
                    series_scope()
                        .optional()
                        .describe("For a series' status: 'this' occurrence (the default with occurrenceDate), 'following' (it and every later one) or 'all' (the whole series, the default without occurrenceDate). 'following' and 'all' take booked or confirmed only."),
                ),
            ]),
            output: booking(),
            handler: handler(update),
            ..defs::calendars_bookings_update()
        },
        Tool {
            input: madops_base::kit::list_query::with_query(z::object([
                ("cursor", z::string().max(400).optional()),
                ("limit", z::coerce_number().int().min(1.0).max(200.0).optional()),
                ("filter", z::enumeration(&["upcoming", "cancelled", "all"]).default(json!("upcoming"))),
                ("from", local_date().optional()),
                ("to", local_date().optional()),
                ("dateBy", date_by()),
                (
                    "view",
                    z::enumeration(&["list", "day", "week", "month"])
                        .default(json!("list"))
                        .describe("list answers what is on from..to: each booking in the day it starts, a series in every day its occurrences still run in. day, week or month takes every booking that overlaps those days."),
                ),
                ("calendarIds", list_param(id()).optional()),
                ("userIds", list_param(id()).optional()),
                ("contactId", id().optional().describe("One Contact's bookings only.")),
                ("opportunityId", id().optional().describe("One Opportunity's appointments only (those linked to it).")),
                ("status", z::string().max(100).optional()),
                ("search", z::string().trim().min(1).max(200).optional().describe("Words in the appointment's title or its Contact's name.")),
                ("sort", z::enumeration(&["start", "-start"]).default(json!("start")).describe("By start: soonest first (start) or latest first (-start).")),
                ("timeZone", time_zone().optional()),
                (
                    "expand",
                    z::enumeration(&["occurrences"])
                        .optional()
                        .describe("occurrences: a series answers one item per occurrence instead of one for the series, each with occurrenceDate and its own start, end and status; status, filter and dates then apply to each occurrence. A single booking's occurrenceDate is null."),
                ),
            ]), "search"),
            output: z::object([
                ("bookings", z::array(booking().extend([("display", z::object([("timeZone", z::string()), ("start", local_start())])), ("occurrenceDate", local_date().nullable().optional())]))),
                ("cursor", z::string().nullable()),
                ("busy", z::array(z::object([("userId", id()), ("start", instant()), ("end", instant()), ("title", z::string().nullable())]))),
            ]),
            handler: madops_base::kit::list_query::query_as("search", handler(list)),
            ..defs::calendars_bookings_list()
        },
        Tool {
            input: z::object([
                ("filter", z::enumeration(&["upcoming", "cancelled", "all"]).default(json!("all"))),
                ("columns", z::array(z::string().max(50)).max(30).default(json!([]))),
                ("from", local_date().optional()),
                ("to", local_date().optional()),
                ("dateBy", date_by()),
                ("calendarIds", list_param(id()).optional()),
                ("userIds", list_param(id()).optional()),
                ("contactId", id().optional()),
                ("opportunityId", id().optional()),
                ("status", z::string().max(100).optional()),
                ("search", z::string().trim().min(1).max(200).optional()),
                ("timeZone", time_zone().optional().describe("The zone from and to are days in; UTC when absent.")),
            ]),
            output: z::object([("id", id()), ("status", z::enumeration(&["queued", "running", "finished"])), ("count", z::number().int()), ("fileId", id().nullable())]),
            handler: handler(export),
            ..defs::calendars_bookings_export()
        },
        Tool { input: payment_input.clone(), output: payment_output.clone(), handler: handler(payment_report), ..defs::calendars_bookings_payment_report() },
        Tool { input: payment_input, output: payment_output, handler: handler(payment_report), ..defs::calendars_bookings_payment_found() },
        Tool { input: takes_input.clone(), output: takes_output.clone(), handler: handler(payment_takes), ..defs::calendars_bookings_payment_takes() },
        Tool { input: takes_input, output: takes_output, handler: handler(payment_takes), ..defs::calendars_bookings_payment_found_takes() },
    ]
}

fn date_by() -> z::Schema {
    z::enumeration(&["appointment", "booked"]).default(json!("appointment")).describe(
        "Whether from and to are days of the appointment (the day it starts in; a series in every day its occurrences still run in) or of when it was booked. The booking Metrics count each occurrence of a series.",
    )
}
