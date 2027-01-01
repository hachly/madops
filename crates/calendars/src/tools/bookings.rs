// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use madops_base::context::{BusinessEventInput, CallResult, Ctx, NestedCallOptions, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, js_number};
use madops_base::visit_source::arrived;
use madops_base::kit::{NewPublicToken, add_public_token, bearer_text, count_visitor_sends, database_now, new_bearer};
use madops_base::record::access::{require_kind_right, require_staff, seen_about};
use madops_base::record::contact_answers::contact_values;
use madops_base::record::country::{phone_country, place_country, place_language, place_locale, typed_phone, user_time_zones};
use madops_base::record::definitions::{NewLink, add_links, link_snapshot, links_to_kind, remove_links, standard_link_label};
use madops_base::record::kinds::standard_values;
use madops_base::record::state::{VisibleOptions, find_records, hold_records, lock_records, owner_partners_of, visible_record};
use madops_base::record::attachments::{CreatedBy, FilePut, OwnedFile, add_owned_file};
use madops_base::record::csv::{csv_cell, csv_file};
use madops_base::record::cursor::{ListAfter, ListPosition, input_key, read_position, write_list_position};
use madops_base::record::exports::{ExportHolds, HeldKeys, holds_json};
use madops_base::record::fields::{LoadFields, hidden_keys, load_fields};
use madops_base::record::fitting::{Fitting, LeftOut, call_fitting, log_arrival};
use madops_base::record::filter::{FilterEnvOptions, QueryOptions, Reader, filter_env, query_records};
use madops_base::record::util::{changed, contact_display_name, forbidden, plural};
use madops_base::record::{BoxesLeft, Place, acting_user, db_of, invalid, json_object, keep_consent_boxes, may_do, named_records, not_found, place_of, place_zone, require_right, rows, text, text_box_left_empty};
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, schedule_event};
use madops_base::shared::email::normalise_email;
use madops_base::shared::form_fields::{FormField, answer_problems, shows, unanswered};
use madops_base::shared::hidden_addresses::hidden_addresses;
use madops_base::shared::local_time::length_in_words;
use madops_base::shared::person_name::{one_line, same_person};
use madops_base::shared::phone::{contact_zone, example_phone, normalise_phone};
use madops_base::shared::postal_address::{address_answer, address_text, postal_address_of};
use madops_base::shared::wall_clock::{date_of, days_then_hours};
use madops_base::shared::words::{language_of, money_said, words};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{PublicToken, RoleAction, Tool, VisitorEntry, handler};
use madops_base::visibility::RecordVisibility;
use madops_base::record::schemas::{json_param, list_param};
use madops_base::typed_secrets::proof_secret;
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::availability::{
    held_times, Fit, FitOptions, NOT_TRASHED, Occurrence, OccurrenceRead, Range, SERIES_STATUSES, SeriesException, SeriesSegment, SeriesSource, Setting, outside_busy, occurrence_of, segment_at, series_status_at, with_segment, Team, available_starts, by_hand_team, calendar_open, closed_on, class_team, fits, is_class, gone_from, live, narrowed_by, occurrences_of, occurrences_read, on_grid, only_who_is_here, pool_of, round_robin_order, series_occurrences, outside_hours,
    full_classes, setting_for, slots, teams_of, BusyRow, SeriesRule, SlotFound,
};
use crate::booking::{
    booking_out, booking_trashed, erased_among, notes_for, notes_of, occurrence_out, remove_reminders, series_span, take_under_contact, take_with, visible_booking, visible_only, bookings_taken, booked_contacts, drop_passed, load_bookings, staff_names,
    BOOKING_COLUMNS, BOOKING_KIND, BookingRow, BookingView, OPPORTUNITY_KIND, OutsideNext, Versioned, booking_out_at, keep_link, keep_row_events, load_booking, log_booking, moved_again, occurrences_out, outside_changed, said_name,
    plan_reminders, reminder_start, series_end, with_notices, with_opportunities, DAYS_WAIT, FACTS_PER_OCCURRENCE, manage_link, calendar_zone, contact_chose_zone, rest_charge_at, went_back as all_went_back, source_of,
};
use crate::calendar::{durations_of, page_link};
use crate::defs;
use madops_base::shared::wall_clock::known_time_zone;
use crate::schemas::{
    SETTABLE_STATUSES, booked_contact, booking, if_cancelled, to_pay as to_pay_schema, booking_with_occurrences, local_start, local_when, money as money_schema, series_scope, booking_to_visitor, booking_to_visitor_with_occurrences, email_address, hours_narrowed, id, instant, local_date, local_time, open_checkout, person, recurrence, slot, when,
};
use crate::sight::hidden_calendars;
use crate::store::{CALENDAR_TOKEN, Find, LOCK, Obj, PAGE_TOKEN, find_object, get_object, insert_object, kinds, list_objects, lock_keys, log_object, same_value, save_object};
use crate::sync::unpark_when;
use crate::time::{DAY, MINUTE, Span, add_days, days_between, local_of, resolve_local, rule_dates, rule_problem, spoken_clock, zone_name, Clock, Rule};
use crate::tools::common::{visitor_answer, add_ons_of, find_link, is_visitor, link_problem, menu_of, open_slots_only, pass_on, pick_add_ons, self_service, start_of, str_of};
use crate::tools::confirmations::{FOLLOW_UP_DUE, plan_confirmation, told_words};
use crate::tools::elsewhere::{recheck_clashes_elsewhere, timed};
use crate::tools::people::{also_booking, alone, busy_among, give_to_contact, given_event, given_team, hand_over, taken_from, teams_given, told_handed};
use crate::tools::visits;
use crate::tools::waitlist::of_link;
use crate::undo::{change_notice, item, visit_notices};

pub const VERIFY_USE: &str = "live-ai-agents.verify.use";
pub const CLOSE_CHECKOUT: &str = "payments.checkouts.close";
const VISITS_TIE: &str = "sites.visits.tie";
pub const PAID_RAISERS: [&str; 3] = ["visitor", "provider", "system"];
pub const BOOKING_TOKEN: &str = "calendars.booking";
const BY_CONTACT: &str = "contact";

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
            return Ok(["own-address", "caller-name"].into_iter().find(|by| by == proven));
        }
    }
    let own = made_by_agent == Some(tenant.principal.id.as_str())
        && tenant.talking_to.as_deref().is_some_and(|t| contact_id == Some(t))
        && created_at.is_some_and(|at| ctx.now() - at < madops_base::kit::OWN_FOR_MS);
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

fn booking_token_of(token: &str) -> PublicToken {
    PublicToken { kind: BOOKING_TOKEN.into(), value: token.into() }
}

pub fn visitor_entry(token: Arc<dyn Fn(&Value) -> Option<PublicToken> + Send + Sync>) -> VisitorEntry {
    VisitorEntry { turnstile: false, token, host: false, portal_host: false, form_on: None, may_call: Vec::new(), own_object: false, proves: None, allowed_hosts: None }
}

#[allow(clippy::too_many_arguments)]
pub async fn setting_of(ctx: &Ctx, db: &Db, place: &Place, calendar_id: &str, cal: &Value, from: i64, to: i64, now: i64, except_ids: &[String]) -> Result<Setting, Error> {
    let mut setting = setting_for(ctx, db, place, calendar_id, cal, from, to, now, except_ids).await?;
    setting.window = self_service(ctx);
    if matches!(ctx.tenant.principal.kind, PrincipalKind::User | PrincipalKind::ConnectedAssistant | PrincipalKind::InAppAssistant) {
        setting.rules.notice_minutes = 0;
    }
    Ok(setting)
}

pub fn by_hand_for(ctx: &Ctx, setting: &Setting) -> Setting {
    let mut out = setting.clone();
    if !open_slots_only(ctx) {
        out.by_hand = true;
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub fn slot_teams(ctx: &Ctx, cal: &Obj, setting: &Setting, teams: &[Team], times: &[Span], seats: i64, path: &str, keeps: &str) -> Result<Vec<Team>, Error> {
    if teams.is_empty() {
        return Err(invalid(path, format!("{NOBODY_LEFT}{}", if self_service(ctx) { "" } else { " Choose who does in this Calendar's settings." })).into());
    }
    if !open_slots_only(ctx) {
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
    let every = length_in_words(num(cal.data.get("slotIntervalMinutes")) as i64);
    Err(invalid(path, format!("That start is not one of this Calendar's slots, which start every {every}.{keeps}")).into())
}

const NOBODY_LEFT: &str = "No one takes these bookings now.";

pub const MAX_SLOT_DAYS: i64 = 62;

const NOT_THEIRS: &str = "That User does not take bookings on this Calendar.";
const CLASS_TAKEN: &str = "Someone else takes that class.";

fn picked_here<'a>(ctx: &Ctx, cal: &Value, user_id: Option<&'a str>) -> Option<&'a str> {
    let assignment = &cal["assignment"];
    let theirs = !self_service(ctx) || madops_base::js::truthy(&assignment["bookerPicks"]);
    user_id.filter(|id| theirs && strings_of(assignment.get("userIds")).iter().any(|u| u == id))
}

pub async fn bookable_calendar(ctx: &Ctx, db: &Db, place: &Place, id: &str, staff_may_book_off: bool, linked: bool) -> Result<Obj, Error> {
    let mut cal = get_object(db, place, kinds::CALENDAR, id, Find::default()).await?;
    if hidden_calendars(ctx, db, place).await?.contains(&cal.id) {
        return Err(not_found().into());
    }
    let visitor = self_service(ctx);
    let active = cal.data.get("active").is_some_and(madops_base::js::truthy);
    let published = cal.data.get("published").is_some_and(madops_base::js::truthy);
    if (!active && (visitor || !staff_may_book_off)) || (visitor && !published && !linked) {
        return Err(not_found().into());
    }
    only_who_is_here(db, place, &mut cal.data).await?;
    Ok(cal)
}

async fn recipient_zone(ctx: &Ctx, contact_id: &str, phone: Option<&str>) -> Result<Option<String>, Error> {
    let typed = contact_zone(None, phone, ctx.now());
    if is_visitor(ctx) {
        return Ok(typed);
    }
    let read = ctx.tools().call("contacts.get", json!({ "id": contact_id })).await?;
    Ok(read.data().map_or(typed, |c| contact_zone(c.get("timeZone").and_then(Value::as_str), c.get("phone").and_then(Value::as_str), ctx.now())))
}

async fn reminders_at(ctx: &Ctx, cal: &Value, contact_id: &str, phone: Option<&str>, occurrences: &[Occurrence], zone: &str) -> Result<Vec<Value>, Error> {
    if cal.get("reminders").and_then(Value::as_array).is_none_or(Vec::is_empty) {
        return Ok(Vec::new());
    }
    let zone = recipient_zone(ctx, contact_id, phone).await?.unwrap_or_else(|| zone.to_owned());
    let starts: Vec<i64> = occurrences.iter().filter(|o| o.state != "cancelled").map(|o| o.start).collect();
    Ok(plan_reminders(cal, &[], &starts, &zone, ctx.now(), "Dropped: its time had passed when the appointment was booked.").into_iter().map(|(r, _)| r).collect())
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

pub async fn guests_besides_booker(ctx: &Ctx, contact_id: Option<&str>, typed: Option<&str>, guests: &[Value]) -> Result<Vec<Value>, Error> {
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

async fn own_zone(ctx: &Ctx, db: &Db, place: &Place) -> Result<String, Error> {
    if acting_user(&ctx.tenant).is_none() {
        return place_zone(db, place).await;
    }
    let read = ctx.tools().call("users.preferences.get", json!({})).await?;
    Ok(read.data().and_then(|d| d.get("timeZone")).and_then(Value::as_str).unwrap_or("UTC").to_owned())
}

pub async fn usable_link(db: &Db, place: &Place, token: &str, calendar_id: &str, now: i64, on_problem: impl Fn(&str) -> Error) -> Result<Obj, Error> {
    let link = find_link(db, place, token).await?;
    let Some(mut link) = link.filter(|l| l.str("calendarId") == Some(calendar_id)) else { return Err(on_problem("This link no longer works.")) };
    if let Some(problem) = link_problem(db, place, &link, now).await? {
        return Err(on_problem(problem));
    }
    if let Some((contact_id, _)) = of_link(db, place, &link).await? {
        set(&mut link.data, "contactId", json!(contact_id));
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
    recurrence(known_time_zone().describe("The zone startsOn and startsAt are given in. The appointments keep their hour in the Calendar's zone.")).extend([("count", z::number().int().positive().max(200.0).optional()), ("until", local_date().optional())])
}

fn js_round(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

pub fn series_rule_of(r: &Value, except_dates: Option<&Value>, start: i64, end: i64, cal: &Value) -> Value {
    let asked = str_of(r, "timeZone").unwrap_or("");
    let zone = calendar_zone(cal, asked);
    let starts_on = str_of(r, "startsOn").unwrap_or("");
    let time = str_of(r, "startsAt").map_or_else(|| local_of(start, asked).time, str::to_owned);
    let first = rule_dates(&rule_of(r)).ok().and_then(|dates| dates.first().cloned()).unwrap_or_else(|| starts_on.to_owned());
    let (kept_on, kept_at) = if zone == asked {
        (first.clone(), time)
    } else {
        let kept = local_of(resolve_local(&first, &time, asked, None).at, &zone);
        (kept.date, kept.time)
    };
    let mut out = Map::new();
    out.insert("rule".into(), r.get("rule").cloned().unwrap_or(Value::Null));
    out.insert("timeZone".into(), json!(zone));
    out.insert("startsOn".into(), json!(starts_on));
    out.insert("startsAt".into(), json!(kept_at));
    if let Some(count) = r.get("count") {
        out.insert("count".into(), count.clone());
    }
    if let Some(until) = r.get("until") {
        out.insert("until".into(), until.clone());
    }
    if kept_on != first {
        out.insert("segments".into(), json!([{ "from": starts_on, "startsAt": kept_at, "dayOffset": days_between(&first, &kept_on) }]));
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
    let stranger = ctx.tenant.principal.kind == PrincipalKind::LiveAiAgent && ctx.tenant.contact_proven.is_none();
    (is_visitor(ctx) || stranger).then(|| invalid(path, format!("{}{keeps}", if num(cal.data.get("seats")) > 1.0 { why("full") } else { why("busy") })))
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

fn rental_lines(cal: &Value, start: i64, end: i64, zone: &str, units: i64) -> Vec<Value> {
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
    let name = format!("{}: {words}", str_of(cal, "name").unwrap_or(""));
    let mut line = json!({ "kind": "rental", "name": name, "amount": money(amount * units as f64, str_of(&per_hour, "currency").unwrap_or("")) });
    if units > 1 {
        line["name"] = json!(format!("{units} × {name}"));
        line["units"] = json!(units);
    }
    vec![line]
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

fn confirmed(input: &Value, total: &Value) -> Result<(), Error> {
    let Some(shown) = input.get("confirmTotal") else { return Ok(()) };
    let (seen, now) = (num(shown.get("amountMicros")), num(total.get("amountMicros")));
    let currency = if now == 0.0 { str_of(shown, "currency") } else { str_of(total, "currency") }.unwrap_or("");
    if seen == now && str_of(shown, "currency") == Some(currency) {
        return Ok(());
    }
    let total = madops_base::shared::money::format(now as i64, currency);
    Err(invalid("confirmTotal", format!("The total changed: it is now {total}. Confirm the new total to pay.")).into())
}

pub fn no_payment() -> Value {
    json!({ "status": "none", "paymentAccountId": null, "paymentIds": [], "paid": null, "due": null, "refunded": null })
}

fn booked_as_of(input: &Value, link: Option<&Obj>, send_to: Option<&str>, other_phone: Option<&str>) -> Value {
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
    if let Some(to) = send_to {
        out.insert("sendTo".into(), json!(to));
    }
    if let Some(phone) = other_phone {
        out.insert("phone".into(), json!(phone));
    }
    out.insert("typedPhone".into(), person.get("phone").cloned().unwrap_or(Value::Null));
    Value::Object(out)
}

fn with_other_phone(ctx: &Ctx, view: &BookingView, row: &BookingRow, mut out: Value) -> Value {
    if let (Some(phone), false) = (row.booked_as.get("phone"), !view.reads_given(row) || hidden_addresses(&ctx.visibility.hidden_fields).phone) {
        out["bookedAs"]["phone"] = phone.clone();
    }
    out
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
    pub booked_for: Option<String>,
    pub quiet: bool,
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
       imported, import_key, source, title, occurrence_facts, booked_as, notices, booked_for, moved_at, synced_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11::jsonb, $12::uuid[], $13::uuid[], $14, $15, $16::jsonb, $17, $18, $19::jsonb, $20::jsonb, $21::jsonb,
       $22::jsonb, $23::jsonb, $24::jsonb, $25, $26, $27, $28, $29, $30, $31, $16::jsonb IS NOT NULL, $32::jsonb, $33::jsonb, $34, '[]'::jsonb,
       CASE WHEN cardinality($12::uuid[]) = 0 OR $28 THEN now() END) RETURNING synced_at IS NULL AS pending",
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
            if b.quiet { Param::json(&Value::Array(with_notices(&Value::Null, hushed(Vec::new(), true, "booked", b.start), now))) } else { Param::Null },
            Param::from(b.booked_for.clone()),
        ],
    )
    .await?;
    add_public_token(db, &NewPublicToken { kind: BOOKING_TOKEN.to_owned(), value: Some(b.token.value.clone()), expires_at: b.token.expires_at, plain: false }).await?;
    keep_link(db, &b.id).await?;
    let Some(row) = load_booking(db, place, &b.id).await? else { return Err(Error::other("a new booking came back empty")) };
    keep_row_events(db, &row, now).await?;
    Ok(row)
}

pub async fn update_booking(db: &Db, place: &Place, row: &BookingRow, now: i64) -> Result<Versioned, Error> {
    let placed = outside_changed(&OutsideNext { status: "$4", start: "$5", end: "$6", recurrence: "$8::jsonb", exceptions: "$9::jsonb" });
    let changed = format!("({placed} OR user_ids[1] IS DISTINCT FROM ($20::uuid[])[1])");
    let sql = format!(
        "UPDATE bookings SET status = $4, start_at = $5, end_at = $6, time_zone = $7, recurrence = $8::jsonb, exceptions = $9::jsonb, series_end_at = $10,
       hold_expires_at = $11, payment = $12::jsonb, reminders = $13::jsonb, answers = $14::jsonb, cancelled_at = $15, reschedules = coalesce($16, reschedules), title = $17,
       location = CASE WHEN $22::jsonb->>'kind' = location->>'kind' THEN location || ($22::jsonb - 'videoUrl') ELSE $22::jsonb END,
       notices = coalesce($18::jsonb, notices), user_ids = $20::uuid[], resource_ids = $21::uuid[], contact_id = $23,
       booked_as = CASE WHEN contact_id = $23 THEN booked_as END, guests = CASE WHEN contact_id = $23 THEN guests ELSE $24::jsonb END,
       booked_for = CASE WHEN contact_id = $23 THEN $25 END, seats = $26, lines = $27::jsonb, total = $28::jsonb, {FACTS_PER_OCCURRENCE},
       moved_at = coalesce($29::jsonb, moved_at, CASE WHEN {DAYS_WAIT} THEN NULL ELSE '[]'::jsonb END),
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
                Param::array(&row.user_ids),
                Param::array(&row.resource_ids),
                Param::json(&row.location),
                text(&row.contact_id),
                Param::json(&row.guests),
                Param::from(row.booked_for.clone()),
                Param::from(row.seats),
                Param::json(&row.lines),
                json_or_null(&row.total),
                if row.moved_at.is_array() { Param::json(&row.moved_at) } else { Param::Null },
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

pub type Who<'a> = (&'a str, Option<&'a str>);

async fn contact_name(db: &Db, place: &Place, contact_id: &str) -> Result<String, Error> {
    let found = standard_values(db, place, "contact", &[contact_id.to_owned()], &["firstName".to_owned(), "lastName".to_owned()], false).await?;
    Ok(found.get(contact_id).map(|v| ["firstName", "lastName"].iter().filter_map(|key| v.get(*key).and_then(Value::as_str)).collect::<Vec<_>>().join(" ")).unwrap_or_default())
}

const BOOKED_FOR: &str = "Who comes, only when it is somebody else than the Contact: their name, or who they are to the Contact when no name is known, such as \"Carmen's guest\" and \"Carmen's guest 2\". Each person gets a booking of their own, and several can be at the same time; for places in a class nobody needs named, give seats instead.";

async fn booked_for(db: &Db, place: &Place, contact_id: &str, input: &Value) -> Result<Option<String>, Error> {
    let typed = input.get("person").map(|p| ["firstName", "lastName"].iter().filter_map(|key| str_of(p, key)).collect::<Vec<_>>().join(" "));
    let name = one_line(str_of(input, "bookedFor").unwrap_or(typed.as_deref().unwrap_or("")));
    if name.is_empty() || same_person(&contact_name(db, place, contact_id).await?, &name) { Ok(None) } else { Ok(Some(name)) }
}

#[allow(clippy::too_many_arguments)]
async fn booked_then(db: &Db, place: &Place, calendar_id: &str, (contact_id, who): Who<'_>, occurrences: &[Occurrence], except: &[String], which: &str) -> Result<Option<String>, Error> {
    let first = occurrences.iter().map(|o| o.start).min().unwrap_or(i64::MAX);
    let last = occurrences.iter().map(|o| o.end).max().unwrap_or(i64::MIN);
    let found = rows(
        db,
        &format!(
            "SELECT {BOOKING_COLUMNS} FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND calendar_id = $3 AND contact_id = $4 AND {which}
       AND start_at < $6 AND coalesce(series_end_at, CASE WHEN recurrence IS NULL THEN end_at ELSE 'infinity'::timestamptz END) > $5 AND NOT (id = ANY ($7::uuid[]))"
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(calendar_id), text(contact_id), text(&iso_ms(first)), text(&iso_ms(last)), Param::array(except)],
    )
    .await?;
    let others: Vec<Option<String>> = found.iter().map(|r| r.str("booked_for")).collect();
    let own = if who.is_some() || others.iter().any(Option::is_some) { contact_name(db, place, contact_id).await? } else { String::new() };
    let same = |other: &Option<String>| who.is_none() && other.is_none() || same_person(who.unwrap_or(&own), other.as_deref().unwrap_or(&own));
    for (row, zone) in found.iter().zip(&others).filter(|(_, other)| same(other)).map(|(r, _)| (BusyRow::from_row(r), r.string("time_zone"))) {
        for theirs in held_times(&row.series(), None)? {
            if occurrences.iter().any(|o| o.start < theirs.end && theirs.start < o.end) {
                return Ok(Some(spoken_clock(theirs.start, &zone, false, Clock::H24)));
            }
        }
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
pub async fn refuse_double_booking(ctx: &Ctx, db: &Db, place: &Place, calendar_id: &str, who: Who<'_>, occurrences: &[Occurrence], except: &[String], path: &str, taken: Option<ToolError>) -> Result<(), Error> {
    if !open_slots_only(ctx) && !matches!(ctx.tenant.principal.kind, PrincipalKind::Workflow | PrincipalKind::WorkflowAiStep) {
        return Ok(());
    }
    let Some(when) = booked_then(db, place, calendar_id, who, occurrences, except, &live()).await? else { return Ok(()) };
    if let Some(taken) = taken {
        return Err(taken.into());
    }
    Err(invalid(path, if self_service(ctx) { format!("You're already booked: {when}.") } else { format!("{} is already booked on this Calendar: {when}. To book somebody else for this Contact, give that person's name.", who.1.unwrap_or("This Contact")) }).into())
}

pub async fn opportunity_locked_first(db: &Db, place: &Place, booking_id: &str, opportunity_id: &str) -> Result<bool, Error> {
    let booked = rows(db, "SELECT contact_id FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(booking_id)]).await?;
    let Some(contact_id) = booked.first().map(|r| r.string("contact_id")) else { return Ok(false) };
    Ok(owner_partners_of(db, place, &[contact_id]).await?.contains(opportunity_id))
}

async fn lock_pair(db: &Db, place: &Place, contact_id: &str, opportunity_id: Option<&str>) -> Result<bool, Error> {
    let Some(opportunity_id) = opportunity_id else { return Ok(false) };
    let paired = owner_partners_of(db, place, &[contact_id.to_owned()]).await?.contains(opportunity_id);
    if paired {
        lock_records(db, place, &[contact_id.to_owned(), opportunity_id.to_owned()]).await?;
    }
    Ok(paired)
}

pub async fn take_booked(db: &Db, place: &Place, contact_id: &str, opportunity_id: Option<&str>) -> Result<(), Error> {
    if lock_pair(db, place, contact_id, opportunity_id).await? {
        return Ok(());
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
        if owner.as_deref() != Some(contact_id) && !links_to_kind(db, place, &record.id, "contact").await?.iter().any(|l| l.other_id == contact_id) {
            return Err(invalid("opportunityId", "The Contact this appointment books is not on that Opportunity. Add them to it first.").into());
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

pub fn form_fields_of(cal: &Value) -> Vec<FormField> {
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

async fn questions_of(ctx: &Ctx, db: &Db, place: &Place, cal: &Obj, services: &[Value]) -> Result<Vec<FormField>, Error> {
    let mut asked = form_fields_of(&cal.data);
    for id in services.iter().filter_map(|s| str_of(s, "calendarId")).filter(|id| *id != cal.id) {
        for field in form_fields_of(&bookable_calendar(ctx, db, place, id, false, false).await?.data) {
            if asked.iter().all(|f| f.key != field.key) {
                asked.push(field);
            }
        }
    }
    Ok(asked)
}

async fn save_answers(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, input: &Value, cal: &Value, asked: &[FormField]) -> Result<(), Error> {
    let Some(answers) = input.get("answers").and_then(Value::as_object) else { return Ok(()) };
    let answered: Vec<FormField> = asked.iter().filter(|f| f.kind != "consent" && shows(f, asked, answers) && !unanswered(f, answers.get(&f.key))).cloned().collect();
    let given = answered.iter().filter_map(|f| Some((f.key.clone(), answers.get(&f.key).map(|v| v.as_str().map_or_else(|| v.clone(), |s| json!(s.trim())))?))).collect();
    let mut values = contact_values(&answered, &given);
    let postal = if is_visitor(ctx) && !values.contains_key("address") { postal_address_of(&given_address(cal, Some(&input["answers"]))) } else { None };
    if values.is_empty() && postal.is_none() || input["unproven"] == true || booked_for(db, place, contact_id, input).await?.is_some() {
        return Ok(());
    }
    lock_pair(db, place, contact_id, str_of(input, "opportunityId")).await?;
    if let Some(postal) = postal {
        let city = postal.city.clone();
        ctx.tools().call("contacts.upsert", json!({ "contactId": contact_id, "address": postal, "city": city, "fillBlankName": true })).await?;
    }
    if values.is_empty() {
        return Ok(());
    }
    if let Some(address) = values.get_mut("address").filter(|a| a["country"].is_null()) {
        set(address, "country", json!(place_country(db, place).await?));
    }
    let mut ask = values.clone();
    ask.insert("contactId".into(), json!(contact_id));
    for flag in ["updatesMatched", "unproven"] {
        ask.insert(flag.into(), json!(true));
    }
    let Fitting { result, mut left_out } = call_fitting(&ctx.tools(), "contacts.upsert", ask, None, NestedCallOptions::default()).await?;
    if let CallResult::Err(error) = result {
        if matches!(error.code, ErrorCode::Internal | ErrorCode::OperationInProgress) {
            return Err(error.into());
        }
        let own = values.shift_remove("fields");
        for (field, written) in values.into_iter().chain(own.as_ref().and_then(Value::as_object).cloned().unwrap_or_default()) {
            if left_out.iter().all(|l| l.field != field) {
                left_out.push(LeftOut { field, written, why: error.message.clone() });
            }
        }
    }
    log_arrival(ctx, contact_id, None, &left_out);
    Ok(())
}

fn price_each(lines: &mut [Value], dates: i64, to_pay: i64) {
    for line in lines.iter_mut().filter(|l| l["kind"] != "product" && !l["amount"].is_null()) {
        let each = line["amount"].clone();
        let times = if line["kind"] == "service" { to_pay } else { dates };
        line["amount"] = money(num(each.get("amountMicros")) * times as f64, str_of(&each, "currency").unwrap_or(""));
        line["each"] = each;
    }
}

pub fn priced_by_date(row: &BookingRow) -> bool {
    row.lines.as_array().into_iter().flatten().any(|l| !l["each"].is_null())
}

fn counts_on(line: &Value, by_visit: bool) -> bool {
    !line["each"].is_null() && !(by_visit && line["kind"] == "service")
}

fn price_on(row: &BookingRow, date: &str) -> (f64, f64) {
    let by_visit = visits::paid_by_visit(row, Some(date));
    let price = row.lines.as_array().into_iter().flatten().filter(|l| counts_on(l, by_visit)).filter_map(|l| amount_micros(l.get("each"))).sum();
    let deposit = if by_visit { 0.0 } else { amount_micros(row.payment.get("depositEach")).unwrap_or(0.0) * row.seats as f64 };
    (price, deposit)
}

fn live_dates(row: &BookingRow) -> Result<Vec<OccurrenceRead>, Error> {
    Ok(occurrences_read(&row.occurrence_source(), None)?.into_iter().filter(|o| !o.cancelled).collect())
}

fn service_line(cal: &Value, seats: i64) -> Vec<Value> {
    let product = cal.get("product").filter(|p| madops_base::js::truthy(p));
    let price = match product {
        Some(product) => product.get("price"),
        None => cal.get("payment").and_then(|p| p.get("price").filter(|p| !p.is_null()).or_else(|| p.get("deposit"))).filter(|p| madops_base::js::truthy(p)),
    };
    if product.is_none() && price.is_none() {
        return Vec::new();
    }
    let amount = money(num(price.and_then(|p| p.get("amountMicros"))) * seats as f64, price.and_then(|p| str_of(p, "currency")).unwrap_or(""));
    vec![json!({ "kind": "service", "name": product.unwrap_or(cal).get("name"), "amount": amount })]
}

pub fn payment_of(cal: &Value, lines: &[Value], pay: Option<&str>, seats: i64) -> Result<Value, Error> {
    let total = total_of(lines)?;
    let Some(payment) = cal.get("payment").filter(|p| p.is_object()) else { return Ok(no_payment()) };
    if total.is_null() || num(total.get("amountMicros")) <= 0.0 {
        return Ok(no_payment());
    }
    let products: f64 = lines.iter().filter(|l| str_of(l, "kind") == Some("product")).map(|l| num(l.get("amount").and_then(|a| a.get("amountMicros")))).sum();
    let own = num(total.get("amountMicros")) - products;
    let each = payment.get("deposit").filter(|d| pay != Some("full") && !d.is_null() && num(d.get("amountMicros")) * (seats as f64) < own);
    let deposit = each.map(|d| money(num(d.get("amountMicros")) * seats as f64, str_of(d, "currency").unwrap_or("")));
    let mut out = Map::new();
    out.insert("status".into(), json!("pending"));
    out.insert("paymentAccountId".into(), payment.get("paymentAccountId").cloned().unwrap_or(Value::Null));
    out.insert("paymentIds".into(), json!([]));
    out.insert("paid".into(), Value::Null);
    out.insert("due".into(), match &deposit {
        Some(d) => money(num(d.get("amountMicros")) + products, str_of(d, "currency").unwrap_or("")),
        None => total.clone(),
    });
    out.insert("refunded".into(), Value::Null);
    if let Some(hours) = payment.get("refundFullHoursBefore").filter(|h| h.is_number()) {
        out.insert("refundFullHoursBefore".into(), hours.clone());
    }
    if let Some(each) = each {
        out.insert("depositEach".into(), each.clone());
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

async fn theirs_of(ctx: &Ctx, db: &Db, place: &Place, cal: &Value, contact_id: &str, input: &Value) -> Result<Value, Error> {
    let typed = address_text(&given_address(cal, input.get("answers")));
    if is_visitor(ctx) || input["unproven"] == true {
        return Ok(json!({ "address": typed }));
    }
    let found = standard_values(db, place, "contact", &[contact_id.to_owned()], &["address".to_owned(), "phone".to_owned()], false).await?;
    let known = found.get(contact_id);
    Ok(json!({ "address": typed.or_else(|| known.and_then(|v| v.get("address")).and_then(address_text)), "phone": known.and_then(|v| v.get("phone")) }))
}

fn refuse_no_address(ctx: &Ctx, location: &Value) -> Result<(), Error> {
    if open_slots_only(ctx) && str_of(location, "kind") == Some("customer") && str_of(location, "address").is_none() {
        return Err(invalid("location.address", "Give the address to come to.").into());
    }
    Ok(())
}

pub fn location_of(cal: &Value, asked: Option<&Value>, theirs: &Value, by_staff: bool) -> Result<Value, Error> {
    let offered: Vec<Value> = cal.get("locations").and_then(Value::as_array).cloned().unwrap_or_default();
    let kind = asked.and_then(|a| str_of(a, "kind")).or_else(|| offered.first().and_then(|l| str_of(l, "kind"))).unwrap_or("none");
    let address = asked.and_then(|a| str_of(a, "address")).map(str::trim).filter(|a| !a.is_empty());
    let found = offered.iter().find(|l| str_of(l, "kind") == Some(kind) && (kind != "address" || address.is_none_or(|a| str_of(l, "address").map(str::trim) == Some(a))));
    let given = found.is_none() && by_staff && kind == "address" && address.is_some();
    if !offered.is_empty() && found.is_none() && !given {
        let ways: Vec<&str> = offered.iter().map(|l| str_of(l, "address").unwrap_or_else(|| str_of(l, "kind").unwrap_or(""))).collect();
        return Err(invalid("location.kind", format!("This Calendar meets by {}.", ways.join(" or "))).into());
    }
    let phone = asked.and_then(|a| a.get("phone").or_else(|| theirs.get("phone").filter(|p| kind == "phone" && !p.is_null())));
    if asked.is_some() && kind == "phone" && phone.is_none() {
        return Err(invalid("location.phone", "Give the number to call.").into());
    }
    let mut out = Map::new();
    out.insert("kind".into(), json!(kind));
    if let Some(provider) = found.and_then(|p| p.get("provider")) {
        out.insert("provider".into(), provider.clone());
    }
    out.insert("videoUrl".into(), Value::Null);
    out.insert("phone".into(), phone.cloned().unwrap_or(Value::Null));
    let at = match kind {
        "customer" => json!(address.or(str_of(theirs, "address"))),
        _ if given => json!(address),
        _ => found.and_then(|f| f.get("address")).cloned().unwrap_or(Value::Null),
    };
    out.insert("address".into(), at);
    Ok(Value::Object(out))
}

async fn drop_lapsed(ctx: &Ctx, db: &Db, place: &Place, link: &Obj) -> Result<(), Error> {
    let held = "FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND link_id = $3 AND status = 'held' ORDER BY id";
    let of = [text(&place.sub_account_id), text(&place.account_id), text(&link.id)];
    let ids: Vec<String> = rows(db, &format!("SELECT id {held}"), &of).await?.iter().map(|r| r.string("id")).collect();
    let Some(first) = ids.first() else { return Ok(()) };
    take_under_contact(db, place, first, true).await?;
    let versions = lock_records(db, place, &ids).await?;
    let found: Vec<BookingRow> = rows(db, &format!("SELECT {BOOKING_COLUMNS} {held}"), &of).await?.iter().map(BookingRow::from_row).collect();
    if found.iter().map(|r| &r.id).ne(&ids) {
        return Err(invalid("linkToken", "This link was used and no longer works.").into());
    }
    close_checkout(ctx, found[0].visit_id.as_deref().unwrap_or(first), CLOSE_CHECKOUT).await?;
    for row in &found {
        let mut next = row.clone();
        next.status = "cancelled".into();
        next.cancelled_at = Some(ctx.now());
        next.hold_expires_at = None;
        next.reminders = Value::Array(remove_reminders(&row.reminder_list(), None, "The place was not paid for in time."));
        let saved = update_booking(db, place, &next, ctx.now()).await?;
        log_booking(ctx, Some(&Versioned { row: row.clone(), version: versions.get(&row.id).copied().unwrap_or(1) }), &saved)?;
    }
    Ok(())
}

pub async fn use_link(ctx: &Ctx, db: &Db, place: &Place, link: &Obj, now: i64) -> Result<(), Error> {
    let locked = get_object(db, place, kinds::LINK, &link.id, LOCK).await?;
    if locked.data.get("usedAt") != link.data.get("usedAt") {
        return Err(invalid("linkToken", "This link was used and no longer works.").into());
    }
    let mut data = locked.data.clone();
    set(&mut data, "usedAt", json!(iso_ms(now)));
    let saved = save_object(db, place, &locked, &data).await?;
    log_object(ctx, Some(&locked), &saved);
    Ok(())
}

pub async fn self_token(ctx: &Ctx, db: &Db) -> Result<Token, Error> {
    let value = new_bearer();
    if !is_visitor(ctx) {
        return Ok(Token { value, expires_at: None });
    }
    let database = database_now(db).await?;
    Ok(Token { value, expires_at: Some(ctx.now().min(database) + 29 * DAY) })
}

pub async fn products_of(ctx: &Ctx, ids: &[String]) -> Result<Vec<Value>, Error> {
    let mut out = Vec::new();
    for (i, id) in ids.iter().enumerate() {
        if self_service(ctx) {
            return Err(invalid("productIds", "A booking page sells no products with a booking yet; staff add them when they book.").into());
        }
        let product = ctx.tools().call("payments.products.get", json!({ "id": id })).await?.into_result().map_err(pass_on)?;
        let name = str_of(&product, "name").unwrap_or("").to_owned();
        let price = product.get("prices").and_then(Value::as_array).and_then(|p| p.iter().find(|p| p.get("active") == Some(&Value::Bool(true)) && p.get("recurring") == Some(&Value::Null))).cloned();
        let Some(price) = price else { return Err(invalid(format!("productIds.{i}"), format!("{name} has no one-time price, so it cannot be sold with a booking.")).into()) };
        out.push(json!({ "kind": "product", "name": name, "amount": price.get("amount"), "priceId": price.get("id") }));
    }
    Ok(out)
}

async fn with_tax(ctx: &Ctx, contact_id: &str, mut products: Vec<Value>) -> Result<Vec<Value>, Error> {
    for line in &mut products {
        let ask = json!({ "contactId": contact_id, "lines": [{ "priceId": line["priceId"], "quantity": 1 }] });
        let Ok(told) = ctx.tools().call("payments.taxes.preview", ask).await?.into_result() else { continue };
        let Some(rate) = told["taxes"].as_array().and_then(|rates| rates.iter().find(|r| num(r["amount"].get("amountMicros")) > 0.0)) else { continue };
        line["tax"] = json!({ "rate": rate["rate"], "amount": rate["amount"], "onTop": told["total"] != line["amount"] });
        line["amount"] = told["total"].clone();
    }
    Ok(products)
}

pub fn booker_phone(typed: &str, country: Option<&str>, path: &str) -> Result<String, Error> {
    match normalise_phone(typed, country) {
        Some(phone) => Ok(phone),
        None => Err(invalid(path, format!("That doesn't look like a phone number. Check the digits, or write it with its country code, such as {}.", example_phone(country))).into()),
    }
}

pub fn unpaid(row: &BookingRow) -> bool {
    match str_of(&row.payment, "status") {
        Some("none") => !row.payment["paymentAccountId"].is_null(),
        status => status == Some("pending"),
    }
}

pub async fn close_checkout(ctx: &Ctx, booking_id: &str, tool: &str) -> Result<(), Error> {
    ctx.tools().call(tool, json!({ "reference": { "kind": BOOKING_TOKEN, "id": booking_id } })).await?.into_result().map_err(pass_on)?;
    Ok(())
}

async fn after_paying(ctx: &Ctx, row: &BookingRow) -> Result<Option<String>, Error> {
    let (db, place) = (db_of(ctx)?, place_of(&ctx.tenant)?);
    let cal = get_object(db, &place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    if let Some(own) = cal.str("redirectUrl").filter(|url| url.starts_with("https://")) {
        return Ok(Some(own.to_owned()));
    }
    let Some(token) = row.public_token.as_deref() else { return Ok(None) };
    Ok(crate::tools::common::booking_origin(ctx).await?.map(|origin| format!("{origin}{}?booked", manage_link(&row.id, Some(token)))))
}

pub fn card_covers(row: &BookingRow, micros: f64) -> bool {
    amount_micros(row.payment.get("cardFor")).is_some_and(|agreed| micros <= agreed)
}

fn rest_of(row: &BookingRow, total: &Value, now: i64) -> Value {
    let due = amount_micros(row.payment.get("due")).unwrap_or(0.0);
    let left = match str_of(&row.payment, "status") {
        Some("pending") if due > 0.0 => amount_micros(Some(total)).unwrap_or(0.0) - amount_micros(row.payment.get("discount")).unwrap_or(0.0) - due,
        Some("part-paid") if !row.payment.get("restFailedAt").is_some_and(madops_base::js::truthy) && !all_went_back(&row.payment) => due,
        _ => 0.0,
    };
    if left <= 0.0 {
        return Value::Null;
    }
    let at = rest_charge_at(&row.payment, row.start_at, now);
    let no_card = str_of(&row.payment, "status") == Some("part-paid") && !row.payment.get("restPaymentId").is_some_and(madops_base::js::truthy) && !card_covers(row, left);
    let by_invoice = at.is_some() && (no_card || given_away(row));
    let on = at.filter(|_| !by_invoice).map(|at| date_of(at, &row.time_zone));
    let mut rest = json!({ "amount": money(left, str_of(total, "currency").unwrap_or("")), "on": on.as_ref().map(|day| day.as_str()) });
    if by_invoice {
        set(&mut rest, "byInvoice", json!(true));
    }
    rest
}

pub fn given_away(row: &BookingRow) -> bool {
    row.payment["restByInvoice"] == true
}

pub fn owes<'a>(visit: &'a [BookingRow], row: &'a BookingRow) -> &'a BookingRow {
    let on = || visit.iter().filter(|r| r.status != "cancelled");
    on().find(|r| !given_away(r)).or_else(|| on().next()).unwrap_or(row)
}

pub async fn rest_to_pay(db: &Db, place: &Place, row: &BookingRow, now: i64) -> Result<Value, Error> {
    let visit = paid_visit(db, place, std::slice::from_ref(row)).await?.and_then(|v| Some((v.all, v.payer?)));
    let in_visit = visit.is_some();
    let (mut all, mut payer) = visit.unwrap_or_else(|| (vec![row.clone()], row.clone()));
    let attended = attended(&all);
    if all.iter().any(|r| r.status != "cancelled") {
        all.retain(|r| r.status != "cancelled");
    }
    if in_visit && str_of(&payer.payment, "status") == Some("part-paid") {
        payer.payment = with_due(&payer.payment, &all);
    }
    if in_visit && payer.payment["restHoursBefore"].is_number() && all.iter().any(given_away) {
        if owes(&all, row).contact_id != row.contact_id {
            return Ok(Value::Null);
        }
        set(&mut payer.payment, "restByInvoice", json!(true));
    }
    let mut rest = rest_of(&payer, &visit_total(&all)?, now);
    if !rest.is_null() && !attended && payer.recurrence.is_none() {
        let cal = get_object(db, place, kinds::CALENDAR, &payer.calendar_id, Find { lock: false, trash: true }).await?;
        if let Some((_, until)) = refund_until(&cal.data, &payer, None, payer.start_at) {
            let open = until >= now && stays_of(&payer).is_empty();
            set(&mut rest, "refund", json!({ "until": open.then(|| iso_ms(until)), "timeZone": payer.time_zone }));
        }
    }
    Ok(rest)
}

fn visit_total(visit: &[BookingRow]) -> Result<Value, Error> {
    total_of(&visit.iter().filter(|r| !r.total.is_null()).map(|r| json!({ "amount": r.total })).collect::<Vec<_>>())
}

pub fn sale_items(row: &BookingRow, due: &Value, name: &str, by_hand: bool) -> Vec<Value> {
    let unsold = row.status != "cancelled" && strings_of(row.payment.get("paymentIds")).is_empty();
    let mut products: Vec<Value> = row.lines.as_array().into_iter().flatten().filter(|l| unsold && l["priceId"].is_string()).cloned().collect();
    let (off, all) = (on_products(row), products.iter().map(|l| num(l["amount"].get("amountMicros"))).sum::<f64>());
    for l in products.iter_mut().filter(|_| off > 0.0) {
        for at in ["/amount", "/tax/amount"] {
            if let Some(amount) = l.pointer_mut(at) {
                let currency = str_of(amount, "currency").unwrap_or("").to_owned();
                let cent = madops_base::shared::money::minor_unit(&currency) as f64;
                *amount = money((num(amount.get("amountMicros")) * (all - off).max(0.0) / all / cent).round() * cent, &currency);
            }
        }
    }
    let mut own = num(due.get("amountMicros")) - products.iter().map(|l| num(l["amount"].get("amountMicros"))).sum::<f64>();
    if by_hand && own < 0.0 {
        products.clear();
        own = num(due.get("amountMicros"));
    }
    let own = (own > 0.0).then(|| json!({ "amount": money(own, str_of(due, "currency").unwrap_or("")), "name": name, "reference": { "kind": BOOKING_TOKEN, "id": row.id }, "quantity": 1 }));
    let sold = |l: Value| {
        let mut sale = json!({ "name": l["name"], "amount": l["amount"], "tax": l["tax"] });
        if by_hand {
            sale["priceId"] = l["priceId"].clone();
            return sale;
        }
        sale["reference"] = json!({ "kind": BOOKING_TOKEN, "id": row.id });
        json!({ "priceId": l["priceId"], "quantity": 1, "agreed": sale })
    };
    own.into_iter().chain(products.into_iter().map(sold)).collect()
}

pub async fn start_checkout(ctx: &Ctx, row: &BookingRow, input: &Value, required: bool, visit: Option<(&Value, &str)>) -> Result<Value, Error> {
    let due = match row.payment.get("due").filter(|d| !d.is_null()) {
        Some(d) => d.clone(),
        None => visit.map_or_else(|| row.total.clone(), |(total, _)| total.clone()),
    };
    let name = visit.map(|(_, services)| services).or_else(|| row.lines.as_array().and_then(|l| l.first()).and_then(|l| l.get("name")).and_then(Value::as_str)).unwrap_or("Appointment");
    let mut items = sale_items(row, &due, name, false);
    let rest = rest_of(row, visit.map_or(&row.total, |(total, _)| total), ctx.now());
    let mut ask = Map::new();
    if let Some(item) = items.first_mut().filter(|i| i.get("reference").is_some()) {
        let deposit = num(due.get("amountMicros")) < num(visit.map_or(&row.total, |(total, _)| total).get("amountMicros"));
        set(item, "payNow", json!(required || deposit));
        if visit.is_none() && priced_by_date(row) {
            let own = item["amount"].clone();
            let dates: Vec<(OccurrenceRead, (f64, f64))> = live_dates(row)?.into_iter().map(|o| (price_on(row, o.original_date.as_deref().unwrap_or("")), o)).map(|(price, o)| (o, price)).filter(|(_, price)| price.0 > 0.0).collect();
            let each = num(own.get("amountMicros")) / dates.len() as f64;
            if dates.iter().all(|(_, price)| *price == dates[0].1) && madops_base::shared::money::is_whole_minor(each as i64, str_of(&own, "currency").unwrap_or("")) {
                set(item, "amount", money(each, str_of(&own, "currency").unwrap_or("")));
                set(item, "quantity", json!(dates.len()));
            }
            set(item, "dates", json!(dates.iter().map(|(o, _)| date_of(o.start, &row.time_zone)).collect::<Vec<_>>()));
        }
        if !rest.is_null() {
            let (db, place) = (db_of(ctx)?, place_of(&ctx.tenant)?);
            set(item, "name", json!(words(place_language(db, &place).await?, "server.booking.depositFor", &[("name", name)])));
            set(item, "rest", rest);
        }
    } else {
        ask.insert("reference".into(), json!({ "kind": BOOKING_TOKEN, "id": row.id }));
    }
    ask.insert("items".into(), Value::Array(items));
    if let Some(account) = row.payment.get("paymentAccountId").filter(|a| !a.is_null()) {
        ask.insert("paymentAccountId".into(), account.clone());
    }
    ask.insert("contactId".into(), json!(row.contact_id));
    if let Some(url) = after_paying(ctx, row).await? {
        ask.insert("returnUrl".into(), json!(url));
    }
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
            let expires = row.hold_expires_at.map_or_else(|| checkout["expiresAt"].clone(), |ends| json!(iso_ms(ends)));
            Ok(json!({ "id": checkout.get("id"), "url": checkout.get("payUrl"), "expiresAt": expires }))
        }
    }
}

fn to_pay(ctx: &Ctx, view: &BookingView, row: &BookingRow, total: &Value, checkout: &Value) -> Value {
    let sees = view.amounts || ctx.tenant.principal.kind == PrincipalKind::LiveAiAgent;
    let due = row.payment.get("due").filter(|due| sees && !due.is_null() && str_of(&row.payment, "status") == Some("pending"));
    let Some(due) = due else { return Value::Null };
    let rest = rest_of(row, total, ctx.now());
    let until = str_of(checkout, "expiresAt").and_then(madops_base::js::date_parse).map(|ends| iso_ms(ends.min(row.start_at)));
    json!({ "amount": due, "deposit": !rest.is_null(), "url": checkout.get("url").filter(|_| view.reads_given(row)), "until": until, "rest": rest })
}

fn asks_deposit(input: &Value, payment: &Value) -> bool {
    input["askDeposit"] == true && input["tellContact"] != false && payment["depositEach"].is_object()
}

async fn keep_checkout(ctx: &Ctx, db: &Db, place: &Place, made: &mut [BookingRow], checkout: &Value, asked: bool) -> Result<(), Error> {
    let given = asked || ctx.tenant.principal.kind == PrincipalKind::LiveAiAgent;
    for row in made.iter_mut().filter(|row| (given || row.status == "held") && !checkout.is_null()) {
        set(&mut row.payment, "checkout", checkout.clone());
        db.execute("UPDATE bookings SET payment = $4 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(&row.id), Param::json(&row.payment)]).await?;
    }
    Ok(())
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
            .filter(|r| first.contains(&reminder_start(r)))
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
    Part(Option<f64>, Value, Option<String>, bool),
    PaidAfterCancel(String, (usize, usize)),
    Overpaid(Value, Option<String>),
    Refused(String, Option<String>, String),
    ByHand(String, String),
    Unfound(String),
    Erased,
}

pub fn refund_due(ctx: &Ctx, row: &BookingRow, cal: &Value, cause: &RefundDueCause) {
    match cause {
        RefundDueCause::Unfound(..) => refund_due_of(ctx, row, cal, cause, None, (1, 1)),
        RefundDueCause::PaidAfterCancel(id, nth) => refund_due_of(ctx, row, cal, cause, Some(id), *nth),
        RefundDueCause::Refused(id, ..) | RefundDueCause::ByHand(id, ..) => refund_due_of(ctx, row, cal, cause, Some(id), (1, 1)),
        RefundDueCause::Part(_, _, from, _) | RefundDueCause::Overpaid(_, from) => refund_due_of(ctx, row, cal, cause, from.as_deref(), (1, 1)),
        RefundDueCause::Contact(_) | RefundDueCause::Erased => {
            let stays = if matches!(cause, RefundDueCause::Contact(_)) { stays_of(row) } else { Vec::new() };
            asks_for_all(ctx, row);
            let ids = all_but(row, &stays);
            for (i, id) in ids.iter().enumerate() {
                refund_due_of(ctx, row, cal, cause, Some(id), (i + 1, ids.len()));
            }
            if ids.is_empty() && stays.is_empty() {
                refund_due_of(ctx, row, cal, cause, None, (1, 1));
            }
        }
    }
}

fn asks_for_all(ctx: &Ctx, row: &BookingRow) {
    raise(ctx, "calendars.booking.rest-paid", &row.id, json!({ "bookingId": row.id, "attentionResolved": refund_due_key(&row.id) }));
}

fn refund_due_of(ctx: &Ctx, row: &BookingRow, cal: &Value, cause: &RefundDueCause, payment_id: Option<&str>, (nth, of): (usize, usize)) {
    let name = str_of(cal, "name").unwrap_or("");
    let in_payments = if payment_id.is_none() { ". Refund it in Payments" } else { "" };
    let (title, detail) = match cause {
        RefundDueCause::PaidAfterCancel(..) => (format!("{name} was paid after it was cancelled"), "That payment was not refunded".to_owned()),
        RefundDueCause::Unfound(amount) => (
            format!("Refund {amount}: {name} was cancelled"),
            "The appointment does not hold this payment, so nothing of it was sent back. Refund it in Payments".to_owned(),
        ),
        RefundDueCause::Overpaid(amount, _) => (
            format!("{name} was paid {} too much", madops_base::shared::money::format(amount_micros(Some(amount)).unwrap_or(0.0) as i64, str_of(amount, "currency").unwrap_or(""))),
            format!("More came in than was owed, and nothing of it was sent back{in_payments}"),
        ),
        RefundDueCause::Refused(_, None, why) => (format!("{name} was cancelled, but not refunded"), why.clone()),
        RefundDueCause::Refused(_, Some(amount), why) => (format!("{name} was cancelled, but {amount} was not refunded"), why.clone()),
        RefundDueCause::ByHand(_, amount) => (
            format!("Hand back {amount}: {name} was cancelled"),
            "It was not paid by card, so nothing was sent back. Record the refund once they have the money. Payments shows who paid".to_owned(),
        ),
        RefundDueCause::Erased => (format!("{name} was cancelled when its Contact was erased"), "It was paid, and nothing was refunded".to_owned()),
        RefundDueCause::Contact(hours) => (
            format!("A refund is due: {name} was cancelled by its Contact"),
            format!("It was cancelled in time for the full refund of the Calendar's {}-hour rule", madops_base::json::js_number(*hours)),
        ),
        RefundDueCause::Part(hours, amount, _, dates) => (
            if *dates { format!("A refund is due: part of a series of {name} was cancelled") } else { format!("A refund is due: places in {name} were given back") },
            format!(
                "{} for them goes back{}{}",
                money_said("en", amount_micros(Some(amount)).unwrap_or(0.0) as i64, str_of(amount, "currency").unwrap_or("")),
                hours.map_or_else(String::new, |hours| format!(": in time for the refund of the Calendar's {}-hour rule", madops_base::json::js_number(hours))),
                in_payments
            ),
        ),
    };
    let title = if of > 1 { format!("{title} (payment {nth} of {of})") } else { title };
    let data = json!({
        "bookingId": row.id,
        "attention": {
            "key": match cause {
                RefundDueCause::Unfound(..) | RefundDueCause::Part(..) | RefundDueCause::Overpaid(..) => refund_due_key(&row.id),
                _ => payment_id.map_or_else(|| refund_due_key(&row.id), |id| payment_refund_due_key(&row.id, id)),
            },
            "kind": "refund-due",
            "title": title,
            "detail": detail,
            "about": { "kind": "booking", "id": row.id },
            "fix": {
                "label": if matches!(cause, RefundDueCause::Unfound(..)) { "Refund it in Payments" } else { "Refund the payment" },
                "tool": if payment_id.is_none() { Value::Null } else { json!("payments.refunds.create") },
                "input": match (&payment_id, cause) {
                    (None, _) => Value::Null,
                    (Some(id), RefundDueCause::Overpaid(amount, _) | RefundDueCause::Part(_, amount, ..)) => json!({ "paymentId": id, "amount": amount, "since": iso_ms(ctx.now()) }),
                    (Some(id), _) => json!({ "paymentId": id }),
                },
                "url": null,
            },
            "deadline": null,
            "right": { "module": "payments", "action": "refund" },
        },
    });
    raise(ctx, "calendars.booking.refund-due", &row.id, data);
}

pub fn refund_due_key(booking_id: &str) -> String {
    format!("booking-refund-due:{booking_id}")
}

pub fn payment_refund_due_key(booking_id: &str, payment_id: &str) -> String {
    format!("booking-refund-due:{booking_id}:{payment_id}")
}

pub fn overpaid_key(booking_id: &str, payment_id: &str) -> String {
    format!("booking-overpaid:{booking_id}:{payment_id}")
}

pub fn refund_due_keys(row: &BookingRow) -> Vec<String> {
    let each = strings_of(row.payment.get("paymentIds"));
    std::iter::once(refund_due_key(&row.id)).chain(each.iter().flat_map(|id| [payment_refund_due_key(&row.id, id), overpaid_key(&row.id, id)])).collect()
}

pub fn rest_failed_key(booking_id: &str) -> String {
    format!("booking-rest-failed:{BOOKING_KIND}:{booking_id}")
}

fn untold(ctx: &Ctx, input: &Value) -> bool {
    !self_service(ctx) && input.get("tellContact") == Some(&Value::Bool(false))
}

fn hushed(notices: Vec<Value>, quiet: bool, kind: &str, start: i64) -> Vec<Value> {
    if !quiet {
        return notices;
    }
    let mut notices = if notices.is_empty() { vec![json!({ "kind": kind, "items": [{ "date": null, "start": iso_ms(start), "previousStart": iso_ms(start) }] })] } else { notices };
    for n in &mut notices {
        set(n, "staffOnly", json!(true));
        set(n, "quiet", json!(true));
    }
    notices
}

pub fn raise(ctx: &Ctx, kind: &str, booking_id: &str, data: Value) {
    let mut data = json_object(&data);
    data.entry("by").or_insert_with(|| json!(if open_slots_only(ctx) { BY_CONTACT } else { "business" }));
    let mut event = BusinessEventInput::new(kind, data);
    event.record_kind = Some(BOOKING_KIND.into());
    event.record_id = Some(booking_id.to_owned());
    ctx.activity.event(event);
}

pub fn was_paid(row: &BookingRow) -> bool {
    matches!(str_of(&row.payment, "status"), Some("paid" | "part-paid")) && !all_went_back(&row.payment)
}

pub fn keep_moved_from(ctx: &Ctx, cal: &Value, next: &mut BookingRow, moved: impl Iterator<Item = (Option<String>, i64, i64)>) {
    let mut kept = next.payment["movedFrom"].as_object().cloned().unwrap_or_default();
    let mut missed = next.payment["movedLate"].as_object().cloned().unwrap_or_default();
    for (date, from, to) in moved.filter(|(_, from, to)| from != to) {
        let date = date.unwrap_or_default();
        let mut stays = if open_slots_only(ctx) && refund_missed(cal, next, Some(&date), from, ctx.now()) {
            strings_of(next.payment.get("paymentIds"))
        } else {
            paid_late(next, Some(&date), from)
        };
        let by_visit = visits::paid_by_visit(next, Some(&date)) && (next.recurrence.is_none() || !date.is_empty());
        if by_visit && (visit_stays(next, Some(&date), from) || open_slots_only(ctx) && !visits::in_time(ctx, cal, from)) {
            stays.push(VISIT.to_owned());
        }
        if !stays.is_empty() {
            missed.insert(late_key(&date, to), json!(stays));
        }
        let counted = kept.get(&date).and_then(Value::as_i64).filter(|at| *at > from).or((!open_slots_only(ctx)).then_some(from));
        match counted {
            Some(at) => kept.insert(date, json!(at)),
            None => kept.shift_remove(&date),
        };
    }
    set(&mut next.payment, "movedFrom", Value::Object(kept));
    if !missed.is_empty() || next.payment["movedLate"].is_object() {
        set(&mut next.payment, "movedLate", Value::Object(missed));
    }
}

fn late_key(date: &str, to: i64) -> String {
    format!("{date}@{to}")
}

fn paid_late(row: &BookingRow, date: Option<&str>, start: i64) -> Vec<String> {
    let still = strings_of(row.payment.get("paymentIds"));
    strings_of(row.payment["movedLate"].get(late_key(date.unwrap_or(""), start))).into_iter().filter(|id| still.contains(id)).collect()
}

const VISIT: &str = "visit";

pub fn visit_stays(row: &BookingRow, date: Option<&str>, start: i64) -> bool {
    strings_of(row.payment["movedLate"].get(late_key(date.unwrap_or(""), start))).iter().any(|kept| kept == VISIT)
}

fn stays_of(row: &BookingRow) -> Vec<String> {
    if priced_by_date(row) { Vec::new() } else { paid_late(row, None, row.start_at) }
}

fn all_but(row: &BookingRow, stays: &[String]) -> Vec<String> {
    strings_of(row.payment.get("paymentIds")).into_iter().filter(|id| !stays.contains(id)).collect()
}

fn refund_until(cal: &Value, row: &BookingRow, date: Option<&str>, start: i64) -> Option<(f64, i64)> {
    let hours = [&cal["payment"], &row.payment].into_iter().filter_map(|p| p["refundFullHoursBefore"].as_f64()).reduce(f64::min)?;
    let counted = row.payment["movedFrom"][date.unwrap_or("")].as_i64().map_or(start, |from| from.max(start));
    Some((hours, start.min(counted - (hours * 3_600_000.0) as i64)))
}

fn refund_missed(cal: &Value, row: &BookingRow, date: Option<&str>, start: i64, now: i64) -> bool {
    refund_until(cal, row, date, start).is_some_and(|(_, until)| until < now)
}

pub fn refund_hours(cal: &Value, row: &BookingRow, date: Option<&str>, start: i64, whole_class: bool, now: i64) -> Option<f64> {
    if !was_paid(row) {
        return None;
    }
    refund_until(cal, row, date, start).filter(|(_, until)| whole_class || *until >= now).map(|(hours, _)| hours)
}

pub fn starts_series(occurrence: &OccurrenceRead) -> bool {
    occurrence.index <= 1
}

#[derive(Clone)]
pub struct PaidSoFar {
    pub kept: f64,
    pub back: f64,
    pub currency: String,
    pub deposit: bool,
    pub promised: f64,
    pub whole: bool,
    pub refundable: bool,
    pub of_a_place: Value,
    pub extra: f64,
    pub stays: Vec<String>,
    pub payment_ids: Vec<String>,
}

async fn left_of(ctx: &Ctx, ids: &[String]) -> Result<Option<f64>, Error> {
    let said = ctx.tools().call("payments.payments.refundable", json!({ "ids": ids })).await?.answered_or(&[ErrorCode::Forbidden, ErrorCode::NotFound])?;
    Ok(said.and_then(|said| amount_micros(said.get("refundable"))))
}

async fn more_promised(ctx: &Ctx, row: &BookingRow, cal: &Value, goes: &[String]) -> Result<bool, Error> {
    let of = |field: &str| amount_micros(row.payment.get(field)).unwrap_or(0.0);
    let promised = of("goesBack") - of("refunded");
    if promised <= 0.0 {
        return Ok(false);
    }
    let (Some(back), Some(left)) = (left_of(ctx, goes).await?, left_of(ctx, &all_but(row, &[])).await?) else { return Ok(false) };
    let asked = promised.min(left);
    if back < asked && asked < promised {
        let amount = money(asked, str_of(&row.payment["paid"], "currency").unwrap_or(""));
        refund_due(ctx, row, cal, &RefundDueCause::Part(None, amount, holds_it_all(ctx, &row.payment, asked).await?, row.recurrence.is_some()));
    }
    Ok(back < asked)
}

pub async fn as_payments_has(ctx: &Ctx, paid: Option<PaidSoFar>) -> Result<Option<PaidSoFar>, Error> {
    let Some(mut paid) = paid else { return Ok(None) };
    if paid.stays.is_empty() {
        return Ok(Some(paid));
    }
    let (stays, goes): (Vec<String>, Vec<String>) = std::mem::take(&mut paid.payment_ids).into_iter().partition(|id| paid.stays.contains(id));
    let mut left = [0.0; 2];
    for (left, ids) in left.iter_mut().zip([goes, stays]) {
        let Some(micros) = left_of(ctx, &ids).await? else { return Ok(None) };
        *left = micros;
    }
    paid.kept = left[0] + left[1];
    paid.back = left[0].max(paid.promised.min(paid.kept));
    if left[1] <= 0.0 {
        paid.of_a_place = Value::Null;
    }
    Ok(Some(paid).filter(|paid| paid.kept > 0.0))
}

pub async fn money_if_cancelled(db: &Db, place: &Place, row: &BookingRow, visit: Option<&[BookingRow]>, now: i64) -> Result<Option<PaidSoFar>, Error> {
    let cancelling = visit.unwrap_or(std::slice::from_ref(row));
    let (payer, stays) = match paid_visit(db, place, cancelling).await? {
        Some(visit) => (visit.payer, visit.stays),
        None => (Some(row.clone()), false),
    };
    let Some(payer) = payer else { return Ok(None) };
    if priced_by_date(&payer) {
        let cal = get_object(db, place, kinds::CALENDAR, &payer.calendar_id, Find { lock: false, trash: true }).await?;
        let to_come: Vec<OccurrenceRead> = live_dates(&payer)?.into_iter().filter(|o| o.end > now).collect();
        return money_of_dates(&cal.data, &payer, &to_come, false, now);
    }
    let kept = amount_micros(payer.payment.get("paid")).unwrap_or(0.0) - amount_micros(payer.payment.get("refunded")).unwrap_or(0.0);
    if kept <= 0.0 {
        return Ok(None);
    }
    let cal = get_object(db, place, kinds::CALENDAR, &payer.calendar_id, Find { lock: false, trash: true }).await?;
    let late = stays_of(&payer);
    let back = !stays && refund_hours(&cal.data, &payer, None, payer.start_at, false, now).is_some() && (late.is_empty() || !all_but(&payer, &late).is_empty());
    let promised = (amount_micros(payer.payment.get("goesBack")).unwrap_or(0.0) - amount_micros(payer.payment.get("refunded")).unwrap_or(0.0)).clamp(0.0, kept);
    Ok(Some(PaidSoFar {
        kept,
        promised,
        whole: back,
        back: if back { kept } else { promised },
        currency: str_of(&payer.payment["paid"], "currency").unwrap_or("").to_owned(),
        deposit: str_of(&payer.payment, "status") == Some("part-paid"),
        refundable: !stays && was_paid(&payer),
        of_a_place: money_of_a_place(&cal.data, row, now)["amount"].clone(),
        extra: 0.0,
        stays: if back { late } else { Vec::new() },
        payment_ids: strings_of(payer.payment.get("paymentIds")),
    }))
}

pub fn money_from_date(cal: &Value, row: &BookingRow, whole: Option<&PaidSoFar>, date: &OccurrenceRead, now: i64) -> Result<(Option<PaidSoFar>, Option<PaidSoFar>), Error> {
    let dated = priced_by_date(row);
    let kept = whole.filter(|_| !dated).map(|paid| PaidSoFar { back: paid.promised.min(paid.kept), whole: false, refundable: false, ..paid.clone() });
    let later: Vec<OccurrenceRead> = live_dates(row)?.into_iter().filter(|o| dated && o.index >= date.index).collect();
    let alone = if dated { money_of_dates(cal, row, std::slice::from_ref(date), false, now)? } else { kept.clone() };
    let from_here = if starts_series(date) { whole.cloned() } else if dated { money_of_dates(cal, row, &later, false, now)? } else { kept };
    Ok((alone, from_here))
}

fn stops_refund(error: &ToolError, asked_only: bool) -> bool {
    error.code == ErrorCode::OperationInProgress || (asked_only && matches!(error.code, ErrorCode::Forbidden | ErrorCode::ApprovalRequired))
}

pub async fn refund_if_due(ctx: &Ctx, db: &Db, place: &Place, row: &BookingRow, whole_class: bool, asked: bool) -> Result<(Value, bool), Error> {
    if all_went_back(&row.payment) {
        let mut out = row.payment.clone();
        set(&mut out, "status", json!("refunded"));
        return Ok((out, true));
    }
    let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let stays = if whole_class || asked { Vec::new() } else { stays_of(row) };
    let goes = all_but(row, &stays);
    let hours = refund_hours(&cal.data, row, None, row.start_at, whole_class, ctx.now()).filter(|_| stays.is_empty() || !goes.is_empty());
    if hours.is_none() && !(asked && was_paid(row)) {
        return Ok((row.payment.clone(), false));
    }
    if more_promised(ctx, row, &cal.data, &goes).await? {
        return Ok((row.payment.clone(), false));
    }
    if let Some(hours) = hours.filter(|_| self_service(ctx)) {
        refund_due(ctx, row, &cal.data, &RefundDueCause::Contact(hours));
        return Ok((row.payment.clone(), false));
    }
    asks_for_all(ctx, row);
    let mut whole = stays.is_empty();
    let mut gone = false;
    let mut unfound = amount_micros(row.payment.get("paid")).unwrap_or(0.0);
    for payment_id in &strings_of(row.payment.get("paymentIds")) {
        let payment = ctx.tools().call("payments.payments.get", json!({ "id": payment_id })).await?.answered_or(&[ErrorCode::Forbidden, ErrorCode::NotFound])?.unwrap_or(Value::Null);
        unfound -= amount_micros(payment.get("amount")).unwrap_or(f64::INFINITY);
        if stays.contains(payment_id) {
            continue;
        }
        let left = amount_micros(payment.get("refundable")).unwrap_or(0.0) as i64;
        if left == 0 && str_of(&payment, "status") == Some("succeeded") {
            continue;
        }
        let amount = payment.get("refundable").filter(|_| left > 0).and_then(|m| str_of(m, "currency")).map(|currency| madops_base::shared::money::format(left, currency));
        if let (Some(amount), Some(true)) = (&amount, payment.get("byHand").and_then(Value::as_bool)) {
            refund_due(ctx, row, &cal.data, &RefundDueCause::ByHand(payment_id.clone(), amount.clone()));
            whole = false;
            continue;
        }
        let made = ctx
            .tools()
            .call_with("payments.refunds.create", json!({ "paymentId": payment_id, "reason": "The appointment was cancelled." }), madops_base::context::NestedCallOptions { key: Some(format!("refund-{payment_id}")), ..Default::default() })
            .await?;
        match made.into_result() {
            Ok(_) => gone = true,
            Err(error) if stops_refund(&error, hours.is_none() && !gone) => return Err(pass_on(error)),
            Err(error) => {
                let why = if may_do(ctx, place, "payments", RoleAction::Refund).await? { error.message } else { "Whoever cancelled it may not refund payments".to_owned() };
                refund_due(ctx, row, &cal.data, &RefundDueCause::Refused(payment_id.clone(), amount, why));
                whole = false;
            }
        }
    }
    if unfound > 0.0 {
        let amount = madops_base::shared::money::format(unfound as i64, row.payment.get("paid").and_then(|p| str_of(p, "currency")).unwrap_or(""));
        refund_due(ctx, row, &cal.data, &RefundDueCause::Unfound(amount));
        whole = false;
    }
    if !whole {
        return Ok((row.payment.clone(), false));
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
    pub quiet: bool,
    pub date: Option<&'a str>,
    pub start: i64,
    pub end: i64,
    pub previous_start: i64,
}

pub async fn notify_of(ctx: &Ctx, cal: &Value, booking_zone: &str, user_ids: &[String], title: String, words: impl Fn(&str, Clock) -> String, record_id: &str) -> Result<Value, Error> {
    let zone = calendar_zone(cal, booking_zone);
    let own = user_time_zones(db_of(ctx)?, &ctx.tenant.account_id, user_ids).await?;
    let mut by_user = Map::new();
    for user in user_ids {
        if let Some(theirs) = own.get(user).filter(|z| **z != zone) {
            by_user.insert(user.clone(), json!({ "body": words(theirs, Clock::H12), "body24h": words(theirs, Clock::H24) }));
        }
    }
    let mut out = json!({ "userIds": user_ids, "module": "calendars", "kind": "booking.new", "title": title, "body": words(&zone, Clock::H12), "body24h": words(&zone, Clock::H24), "recordId": record_id });
    if !by_user.is_empty() {
        set(&mut out, "byUser", Value::Object(by_user));
    }
    Ok(out)
}

pub fn told_staff(cal: &Value, booked: &[String]) -> Option<Vec<String>> {
    if !cal.get("notifyStaff").is_some_and(madops_base::js::truthy) {
        return None;
    }
    let mut told = booked.to_vec();
    told.extend(strings_of(cal.get("tellUserIds")).into_iter().filter(|id| !booked.contains(id)));
    Some(told)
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
    if t.quiet {
        data.insert("tellContact".into(), json!(false));
    }
    if let Some(p) = proven_by {
        data.insert("provenBy".into(), json!(p));
    }
    if let Some(told) = told_staff(cal, &saved.user_ids).filter(|_| notify > 0) {
        let name = str_of(cal, "name").unwrap_or("");
        let title = if notify > 1 { format!("Appointments moved: {name}") } else { format!("Appointment moved: {name}") };
        let words = |zone: &str, clock: Clock| {
            let when = spoken_clock(t.start, zone, true, clock);
            if notify > 1 { format!("{notify} appointments, from {when}") } else { format!("Now {when}") }
        };
        let mut told = notify_of(ctx, cal, &saved.time_zone, &told, title, words, &row.id).await?;
        set(&mut told, "count", json!(notify));
        data.insert("notify".into(), told);
    }
    raise(ctx, "calendars.booking.rescheduled", &row.id, Value::Object(data));
    if notify > 0 {
        taken_from(ctx, cal, row, saved, t.previous_start).await?;
    }
    Ok(())
}

pub fn status_changed(ctx: &Ctx, row: &BookingRow, from: &str, to: &str, date: Option<&str>, start: i64, more: Option<(&str, Value)>) {
    let mut data = json!({ "bookingId": row.id, "calendarId": row.calendar_id, "contactId": row.contact_id, "from": from, "to": to, "status": to, "occurrenceDate": date, "start": iso_ms(start) });
    if let Some((key, value)) = more {
        set(&mut data, key, value);
    }
    raise(ctx, "calendars.booking.status-changed", &row.id, data);
}

#[allow(clippy::too_many_arguments)]
pub async fn cancelled_event(ctx: &Ctx, row: &BookingRow, cal: &Value, date: Option<&str>, start: i64, reason: Option<&str>, proven_by: Option<&str>, notify: usize, quiet: bool) -> Result<(), Error> {
    let mut data = Map::new();
    if quiet {
        data.insert("tellContact".into(), json!(false));
    }
    data.insert("bookingId".into(), json!(row.id));
    data.insert("calendarId".into(), json!(row.calendar_id));
    data.insert("contactId".into(), json!(row.contact_id));
    data.insert("occurrenceDate".into(), json!(date));
    data.insert("start".into(), json!(iso_ms(start)));
    data.insert("reason".into(), json!(reason));
    if date.is_none() && row.visit_id.is_none() && row.payment.get("restFailedAt").is_some_and(|at| !at.is_null()) {
        data.insert("attentionResolved".into(), json!(rest_failed_key(&row.id)));
    }
    if let Some(p) = proven_by {
        data.insert("provenBy".into(), json!(p));
    }
    if let Some(told) = told_staff(cal, &row.user_ids).filter(|_| notify > 0) {
        let name = str_of(cal, "name").unwrap_or("");
        let title = if notify > 1 { format!("Appointments cancelled: {name}") } else { format!("Appointment cancelled: {name}") };
        let words = |zone: &str, clock: Clock| {
            let when = spoken_clock(start, zone, true, clock);
            if notify > 1 { format!("{notify} appointments, from {when}") } else { format!("It was {when}") }
        };
        let mut told = notify_of(ctx, cal, &row.time_zone, &told, title, words, &row.id).await?;
        set(&mut told, "count", json!(notify));
        data.insert("notify".into(), told);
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
        &format!("SELECT {BOOKING_COLUMNS} FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND visit_id = $3 AND contact_id = $4 AND status NOT IN ('cancelled', 'showed', 'no-show') ORDER BY start_at, id"),
        &[text(&place.sub_account_id), text(&place.account_id), text(visit), text(&row.contact_id)],
    )
    .await?;
    if on.is_empty() || (on.len() == 1 && on[0].string("id") == row.id) {
        return Ok(None);
    }
    Ok(Some(on.iter().map(|r| if r.string("id") == row.id { row.clone() } else { BookingRow::from_row(r) }).collect()))
}

pub async fn meant<'a>(ctx: &Ctx, db: &Db, place: &Place, row: &BookingRow, date: Option<&str>, scope: Option<&'a str>) -> Result<(Option<Vec<BookingRow>>, &'a str), Error> {
    if open_slots_only(ctx) && row.recurrence.is_some() && row.status != "cancelled" && date.is_none() && scope.is_none() {
        let coming = occurrences_read(&row.occurrence_source(), None)?.into_iter().filter(|o| !o.cancelled && o.end > ctx.now()).count();
        if coming > 1 {
            return Err(invalid("scope", format!("This appointment repeats, and {coming} of its dates are still to come. Ask which one is meant and name it with occurrenceDate, or use the scope \"all\" if all of them are.")).into());
        }
    }
    Ok((visit_rows(db, place, row).await?, scope.unwrap_or(if date.is_none() { "all" } else { "this" })))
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
    let db = db_of(&ctx)?;
    let found = load_bookings(db, &place, &ids).await?;
    let contacts = booked_contacts(&ctx, db, &place, &found).await?;
    let locale = place_locale(db, &place).await?;
    let mut names = BTreeMap::new();
    for row in &found {
        let Some(contact) = contacts.get(&row.id).and_then(Value::as_object) else { continue };
        let source = row.booked_as.as_object().filter(|_| row.booked_for.is_none()).unwrap_or(contact);
        let shown: Map<String, Value> = ["firstName", "lastName"].iter().filter(|key| contact.contains_key(**key)).filter_map(|key| source.get(*key).map(|v| ((*key).to_owned(), v.clone()))).collect();
        if !shown.is_empty() {
            names.insert(row.id.clone(), said_name(row, &contact_display_name(&Value::Object(shown)), language_of(locale.as_deref())));
        }
    }
    Ok(names)
}

async fn created(ctx: &Ctx, row: &BookingRow, cal: &Value, on_menu: bool, quiet: bool, paid: bool) -> Result<(), Error> {
    if row.status == "held" {
        return Ok(());
    }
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
    if quiet {
        data.insert("tellContact".into(), json!(false));
    }
    if paid {
        data.insert("by".into(), json!(BY_CONTACT));
    }
    data.insert("notifyStaff".into(), cal.get("notifyStaff").cloned().unwrap_or(Value::Null));
    data.insert("confirmations".into(), Value::Array(confirmations));
    if let Some(told) = told_staff(cal, &row.user_ids) {
        let name = str_of(cal, "name").unwrap_or("");
        let place = at_place(row);
        let words = |zone: &str, clock: Clock| format!("{}{place}", spoken_clock(row.start_at, zone, true, clock));
        let notify = notify_of(ctx, cal, &row.time_zone, &told, format!("New appointment: {name}"), words, &row.id).await?;
        data.insert("notify".into(), notify);
    }
    raise(ctx, "calendars.booking.created", &row.id, Value::Object(data));
    Ok(())
}

async fn hold_booked(ctx: &Ctx, db: &Db, place: &Place, row: &BookingRow, paid: bool) -> Result<(), Error> {
    let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let menu = menu_of(db, place).await?;
    created(ctx, row, &cal.data, on_menu(menu.as_ref(), &cal.id), false, paid).await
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

fn slot_range(input: &Value, cal: &Obj) -> Result<(String, i64, i64), Error> {
    let cal_zone = cal.str("timeZone").unwrap_or("");
    let fixed = cal.data.get("fixedTimeZone").is_some_and(madops_base::js::truthy);
    let zone = if fixed { cal_zone } else { str_of(input, "timeZone").unwrap_or(cal_zone) }.to_owned();
    let from_date = str_of(input, "from").unwrap_or("");
    let to_date = str_of(input, "to").unwrap_or("");
    if madops_base::json::js_cmp(to_date, from_date) == std::cmp::Ordering::Less {
        return Err(invalid("to", "The range ends before it starts.").into());
    }
    if days_between(from_date, to_date) > MAX_SLOT_DAYS {
        return Err(invalid("to", format!("List at most {MAX_SLOT_DAYS} days at a time.")).into());
    }
    let from = resolve_local(from_date, "00:00", &zone, None).at;
    let to = resolve_local(&add_days(to_date, 1), "00:00", &zone, None).at;
    Ok((zone, from, to))
}

fn takes_it(setting: &Setting, picked: Option<&str>, team: &Team, start: i64, end: i64) -> bool {
    let class = class_team(setting, team, start, end);
    picked.is_none_or(|id| class.as_ref().unwrap_or(team).user_ids.iter().any(|u| u == id))
}

#[allow(clippy::too_many_arguments)]
async fn keep_followed(ctx: &Ctx, db: &Db, place: &Place, found: &mut Vec<SlotFound>, after: i64, cal: &Obj, picked: Option<&str>, teams: &[Team], minutes: i64, seats: i64, except_ids: &[String]) -> Result<(), Error> {
    let (Some(first), Some(last)) = (found.first().map(|s| s.start + after), found.last().map(|s| s.start + after)) else { return Ok(()) };
    let setting = setting_of(ctx, db, place, &cal.id, &cal.data, first, last + minutes * MINUTE, ctx.now(), except_ids).await?;
    let starts: Vec<i64> = found.iter().map(|slot| slot.start + after).collect();
    let free = available_starts(&setting, teams, &starts, minutes, seats)?;
    found.retain(|slot| {
        let at = slot.start + after;
        free.contains(&at) && teams.first().is_none_or(|team| takes_it(&setting, picked, team, at, at + minutes * MINUTE))
    });
    Ok(())
}

fn slots_out(found: &[SlotFound], cal: &Obj, zone: &str, narrowed: &Team) -> Value {
    json!({
        "timeZone": zone,
        "slots": found.iter().map(|slot| slot_out(&cal.data, slot, zone)).collect::<Vec<_>>(),
        "narrowedBy": narrowed_out(narrowed),
    })
}

fn tell_hours(out: &mut Value, input: &Value, zone: &str, setting: &Setting, teams: &[Team], lead: i64, length: i64) -> Result<(), Error> {
    if input.get("start").is_some() || input.get("local").is_some() {
        let start = start_of(input, zone)?.at - lead;
        out["outsideHours"] = json!(outside_hours(setting, teams, start, start + length));
    }
    Ok(())
}

async fn slots_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let now = ctx.now();
    if let Some(id) = str_of(&input, "bookingId") {
        return slots_to_move(&input, &ctx, db, &place, id).await;
    }
    let calendar_id = str_of(&input, "calendarId").unwrap_or("").to_owned();
    let link = match str_of(&input, "linkToken") {
        None => None,
        Some(token) => Some(usable_link(db, &place, token, &calendar_id, now, |message| ToolError::new(ErrorCode::NotFound, message).into()).await?),
    };
    let cal = bookable_calendar(&ctx, db, &place, &calendar_id, false, link.is_some()).await?;
    let (zone, from, to) = slot_range(&input, &cal)?;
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
    let mut next = Vec::new();
    for id in &services {
        next.push(bookable_calendar(&ctx, db, &place, id, false, false).await?);
    }
    let asked_for = str_of(&input, "userId");
    let user_id = picked_here(&ctx, &cal.data, asked_for);
    if asked_for.is_some() && user_id.is_none() && !next.iter().any(|n| picked_here(&ctx, &n.data, asked_for).is_some()) {
        return Err(invalid("userId", NOT_THEIRS).into());
    }
    let setting = setting_of(&ctx, db, &place, &cal.id, &cal.data, from, to + minutes * MINUTE, now, &[]).await?;
    let teams = teams_of(&cal.data, user_id, None);
    let seats = input.get("seats").and_then(Value::as_f64).map_or(1, |s| s as i64);
    let theirs = |slot: &SlotFound| user_id.is_none_or(|id| slot.team.user_ids.iter().any(|u| u == id));
    let mut found = slots(&setting, &teams, from, to, minutes, seats)?;
    found.retain(theirs);
    let mut after = minutes * MINUTE;
    for (id, next) in services.iter().zip(&next) {
        let next_minutes = num(next.data.get("durationMinutes")) as i64 + later_add_ons.iter().find(|(k, _)| k == id).map_or(0, |(_, n)| *n);
        let picked = picked_here(&ctx, &next.data, asked_for);
        keep_followed(&ctx, db, &place, &mut found, after, next, picked, &teams_of(&next.data, picked, None), next_minutes, 1, &[]).await?;
        after += next_minutes * MINUTE;
    }
    let mut out = slots_out(&found, &cal, &zone, &narrowed_by(&setting, &teams, from, to));
    if is_class(&cal.data) && services.is_empty() {
        let full = full_classes(&setting, &teams, from, to, minutes);
        out["full"] = full.iter().filter(|slot| theirs(slot)).map(|slot| slot_out(&cal.data, slot, &zone)).collect();
    }
    tell_hours(&mut out, &input, &zone, &setting, &teams, 0, minutes * MINUTE)?;
    Ok(out)
}

struct When<'a> {
    start: i64,
    path: &'static str,
    zone: String,
    contact_id: String,
    phone: Option<&'a str>,
    now: i64,
    link: Option<&'a Obj>,
    send_to: Option<&'a str>,
    other_phone: Option<&'a str>,
    booked_for: Option<&'a str>,
    products: &'a [Value],
}

async fn create(raw: Value, ctx: Ctx) -> Result<Value, Error> {
    let quiet = untold(&ctx, &raw);
    let out = booking_create(raw, ctx.clone()).await?;
    let out = with_told(&ctx, "booked", quiet, None, out).await?;
    Ok(visitor_answer(&ctx, out))
}

async fn stood(ctx: &Ctx, input: &Value) -> Result<Option<(String, String)>, Error> {
    let place = place_of(&ctx.tenant)?;
    let found = rows(
        db_of(ctx)?,
        "SELECT b.status, (SELECT string_agg(r.version::text, ',' ORDER BY r.id) FROM bookings v JOIN records r ON r.sub_account_id = v.sub_account_id AND r.account_id = v.account_id AND r.id = v.id
          WHERE v.sub_account_id = $1 AND v.account_id = $2 AND (v.id = b.id OR v.visit_id = b.visit_id)) AS versions
         FROM bookings b WHERE b.sub_account_id = $1 AND b.account_id = $2 AND b.id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(str_of(input, "id").unwrap_or(""))],
    )
    .await?;
    Ok(found.first().map(|r| (r.string("status"), r.string("versions"))))
}

async fn with_told(ctx: &Ctx, change: &str, quiet: bool, before: Option<(String, String)>, mut out: Value) -> Result<Value, Error> {
    if !matches!(ctx.tenant.principal.kind, PrincipalKind::User | PrincipalKind::ConnectedAssistant | PrincipalKind::InAppAssistant | PrincipalKind::Routine | PrincipalKind::App) {
        return Ok(out);
    }
    if before.is_some() && before == stood(ctx, &out).await? {
        return Ok(out);
    }
    let held = before.as_ref().map_or(out["status"] == "held", |(status, _)| status == "held");
    let words = if quiet {
        "Nobody, as asked.".to_owned()
    } else if held && change == "cancelled" {
        "Nobody: it was never paid for.".to_owned()
    } else if held {
        "Nobody yet: the confirmation goes once it is paid.".to_owned()
    } else {
        told_words(ctx, change, &out).await?
    };
    set(&mut out, "told", json!(words));
    Ok(out)
}

async fn booking_create(raw: Value, ctx: Ctx) -> Result<Value, Error> {
    let view = &crate::tools::common::booking_view(&ctx).await?;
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
    if let Some(link) = link.as_ref().filter(|l| l.data.get("usedAt").is_some_and(|v| !v.is_null())) {
        drop_lapsed(&ctx, db, &place, link).await?;
    }
    let mut cal = bookable_calendar(&ctx, db, &place, &calendar_id, true, link.is_some()).await?;
    if let Some(resource_id) = str_of(&input, "resourceId") {
        if self_service(&ctx) || !strings_of(cal.data.pointer("/resources/resourceIds")).iter().any(|r| r == resource_id) {
            return Err(invalid("resourceId", "This Calendar does not use that Resource.").into());
        }
        if cal.data["resources"]["pick"] == "one-of" {
            cal.data["resources"]["resourceIds"] = json!([resource_id]);
        }
    }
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
            return Err(invalid("durationMinutes", format!("Pick one of these lengths: {}.", durations.iter().map(|m| length_in_words(*m)).collect::<Vec<_>>().join(", "))).into());
        }
        start + (minutes + extra_minutes(&add_ons)) * MINUTE
    };
    let mut lines = if rental { rental_lines(&cal.data, start, end, &zone, seats) } else { service_line(&cal.data, seats) };
    for a in &add_ons {
        lines.push(json!({ "kind": "add-on", "name": a.get("name"), "amount": a.get("price") }));
    }
    lines.extend(products.iter().cloned());
    let total = total_of(&lines)?;

    let asked = if visitor || input.get("answers").is_some() { questions_of(&ctx, db, &place, &cal, &service_list).await? } else { Vec::new() };
    let contact_id: String;
    let mut send_to: Option<String> = None;
    let mut other_phone: Option<String> = None;
    let mut made = false;
    if let Some(link_contact) = link.as_ref().and_then(|l| l.str("contactId")).filter(|c| !c.is_empty()) {
        contact_id = link_contact.to_owned();
        save_answers(&ctx, db, &place, &contact_id, &input, &cal.data, &asked).await?;
        take_booked(db, &place, &contact_id, opportunity_id.as_deref()).await?;
        let record = find_records(db, &place, std::slice::from_ref(&contact_id), false).await?.get(&contact_id).cloned();
        if record.is_none_or(|r| r.kind != "contact" || r.deleted_at.is_some()) {
            return Err(not_found().into());
        }
    } else if let Some(given) = str_of(&input, "contactId") {
        save_answers(&ctx, db, &place, given, &input, &cal.data, &asked).await?;
        take_booked(db, &place, given, opportunity_id.as_deref()).await?;
        let record = visible_record(&ctx, &place, given, VisibleOptions { lock: false, trash: false }).await?;
        if record.kind != "contact" {
            return Err(not_found().into());
        }
        contact_id = record.id;
    } else if let Some(person) = input.get("person").cloned() {
        if !["email", "phone"].iter().any(|key| str_of(&person, key).is_some_and(|v| !v.trim().is_empty())) {
            return Err(invalid("person.email", "Add an email or a phone number.").into());
        }
        if let Some(named) = &opportunity_id {
            let values = standard_values(db, &place, OPPORTUNITY_KIND, std::slice::from_ref(named), &["contactId".to_owned()], false).await?;
            if let Some(expected) = values.get(named).and_then(|v| v.get("contactId")).and_then(Value::as_str) {
                if owner_partners_of(db, &place, &[expected.to_owned()]).await?.contains(named.as_str()) {
                    lock_records(db, &place, &[expected.to_owned(), named.clone()]).await?;
                }
            }
        }
        let mut ask = Map::new();
        ask.insert("firstName".into(), person.get("firstName").cloned().unwrap_or(Value::Null));
        for key in ["lastName", "email", "phone"] {
            if let Some(v) = person.get(key) {
                ask.insert(key.into(), v.clone());
            }
        }
        if visitor {
            let source = format!("Booking page: {}", cal.str("name").unwrap_or(""));
            ask.insert("source".into(), json!(madops_base::shared::js::slice(&source, 0, Some(200))));
            let mut from = arrived(input.get("cameFrom"));
            from.extend([("via".to_owned(), json!("calendar")), ("throughId".to_owned(), json!(cal.id))]);
            ask.insert("attribution".into(), Value::Object(from));
        }
        ask.insert("fillBlankName".into(), json!(true));
        if !visitor {
            require_right(&ctx, &place, "contacts", RoleAction::Create, "adding whoever is booked").await?;
        }
        let upsert = ctx.tools().call("contacts.upsert", Value::Object(ask)).await?.into_result().map_err(pass_on)?;
        contact_id = upsert.get("contact").and_then(|c| c.get("id")).and_then(Value::as_str).unwrap_or("").to_owned();
        made = upsert["result"] == "created";
        if let (true, Some(phone), Some(asked)) = (visitor && made && input["consent"] == false, str_of(&person, "phone"), cal.data["form"].get("consent").filter(|c| c.is_object())) {
            text_box_left_empty(&ctx, db, &place, asked, phone, Some(&contact_id)).await?;
        }
        if let (true, Some(visit), Some(page)) = (visitor && made, str_of(&input, "visitorToken"), input["cameFrom"]["page"].as_str()) {
            match ctx.tools().call(VISITS_TIE, json!({ "page": page, "visitorToken": visit, "contactId": contact_id })).await?.into_result() {
                Err(error) if !matches!(error.code, ErrorCode::UnknownTool | ErrorCode::Forbidden | ErrorCode::NotFound) => return Err(pass_on(error)),
                _ => {}
            }
        }
        let on_file = |list: &str, value: &String| upsert["contact"][list].as_array().into_iter().flatten().any(|v| v["value"].as_str() == Some(value.as_str()));
        send_to = str_of(&person, "email").and_then(normalise_email).filter(|email| !on_file("emails", email));
        other_phone = str_of(&person, "phone").map(str::to_owned).filter(|phone| !on_file("phones", phone));
        save_answers(&ctx, db, &place, &contact_id, &input, &cal.data, &asked).await?;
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
    let page = format!("{}{}", view.origin.as_deref().unwrap_or(""), page_link(cal.slug.as_deref().unwrap_or("")));
    if let Some(consent) = cal.data.get("form").and_then(|f| f.get("consent")).filter(|c| madops_base::js::truthy(c)) {
        if input.get("consent") == Some(&Value::Bool(true)) {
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
    if visitor {
        let none = Map::new();
        let given = input["answers"].as_object().unwrap_or(&none);
        let typed = |kind: &str| {
            let own = Some(Some(format!("contact.{kind}")));
            let answered = || asked.iter().rev().filter(|f| f.map_to == own && shows(f, &asked, given)).find_map(|f| given.get(&f.key)?.as_str());
            [str_of(&input["person"], kind), answered()].into_iter().flatten().map(str::trim).find(|v| !v.is_empty()).map(str::to_owned)
        };
        let left = BoxesLeft { email: typed("email"), phone: typed("phone"), page, empty_counts: made, made: Some(&contact_id) };
        let shown: Vec<&FormField> = asked.iter().filter(|f| shows(f, &asked, given)).collect();
        let unkept = keep_consent_boxes(&ctx, db, &place, &shown, given, &left).await?;
        let label = |key: &str| asked.iter().find(|f| f.key == key).map_or(key, |f| f.label.as_str()).to_owned();
        log_arrival(&ctx, &contact_id, None, &unkept.into_iter().map(|(key, why)| LeftOut { field: label(&key), written: Value::Null, why }).collect::<Vec<_>>());
    }
    let booked_for = booked_for(db, &place, &contact_id, &input).await?;
    let phone = input.get("person").and_then(|p| p.get("phone")).and_then(Value::as_str);
    let pool_ids = strings_of(cal.data.get("assignment").and_then(|a| a.get("userIds")));
    let user_id = str_of(&input, "userId");
    if service_list.is_empty() && user_id.is_some() && picked_here(&ctx, &cal.data, user_id).is_none() {
        return Err(invalid("userId", NOT_THEIRS).into());
    }
    lines.truncate(lines.len() - products.len());
    let products = with_tax(&ctx, &contact_id, products).await?;
    lines.extend(products.iter().cloned());
    let total = total_of(&lines)?;
    if !service_list.is_empty() {
        let when = When { start, path, zone, contact_id, phone, now, link: link.as_ref(), send_to: send_to.as_deref(), other_phone: other_phone.as_deref(), booked_for: booked_for.as_deref(), products: &products };
        return book_visit(&ctx, db, &place, &cal, &input, &when, view).await;
    }

    let pool = pool_of(&cal.data);
    let mut keys = vec![cal.id.clone()];
    keys.extend(pool.user_ids.iter().cloned());
    keys.extend(pool.resource_ids.iter().cloned());
    lock_keys(db, &keys).await?;
    let mut rule: Option<Value> = None;
    let occurrences: Vec<Occurrence> = match input.get("recurrence") {
        Some(r) => {
            let made = series_rule_of(r, input.get("exceptDates"), start, end, &cal.data);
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
    let hides = visitor || input["unproven"] == true;
    if !hides {
        refuse_double_booking(&ctx, db, &place, &cal.id, (&contact_id, booked_for.as_deref()), &occurrences, &[], "contactId", None).await?;
    }
    let round_robin = cal.data.get("assignment").and_then(|a| a.get("mode")).and_then(Value::as_str) == Some("round-robin");
    let order = if round_robin && user_id.is_none() { Some(round_robin_order(db, &place, &cal.id, &pool_ids, Some(&contact_id)).await?) } else { None };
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
    let asks = !matches!(ctx.tenant.principal.kind, PrincipalKind::Workflow | PrincipalKind::App);
    if rule.is_some() && asks && input.get("onClosedDays") != Some(&Value::Bool(true)) {
        let closed: Vec<String> = occurrences.iter().filter(|o| closed_on(&setting, &team, o.start, o.end)).filter_map(|o| o.original_date.clone()).collect();
        if !closed.is_empty() {
            return Err(invalid("recurrence", format!("These dates are closed days: {}. Send the series again with them in exceptDates to skip them, or with onClosedDays true to book them too.", closed.join(", "))).into());
        }
    }
    let team = class_team(&setting, &team, start, end).filter(|_| rule.is_none()).unwrap_or(team);
    if user_id.is_some_and(|id| !team.user_ids.iter().any(|u| u == id)) {
        return Err(invalid("userId", CLASS_TAKEN).into());
    }
    if hides {
        refuse_double_booking(&ctx, db, &place, &cal.id, (&contact_id, booked_for.as_deref()), &occurrences, &[], path, Some(taken_refusal(&cal, &teams, path, order.is_some()))).await?;
    }

    let booking_id = new_id();
    let known = !visitor || link.as_ref().is_some_and(|l| l.str("contactId").is_some_and(|c| !c.is_empty()) && l.data["typed"] != true);
    let seat = visits::Seat { booking_id: &booking_id, contact_id: &contact_id, seats };
    let classes = occurrences.iter().map(|o| (o.original_date.clone(), o.start)).collect();
    let visits = visits::take(&ctx, &cal, &seat, classes, known && input.get("useVisits") != Some(&Value::Bool(false)), &mut lines).await?;
    let reached = visits["dates"].as_array().map_or(0, Vec::len);
    let by_visit = !visits.is_null() && (rule.is_none() || reached == occurrences.len());
    let (mut paying, mut pay) = (1, str_of(&input, "pay").filter(|_| !by_visit));
    if rule.is_some() {
        paying = (occurrences.len() - reached) as i64;
        price_each(&mut lines, occurrences.len() as i64, paying);
        pay = if by_visit { Some("full") } else { pay };
    }
    let total = if by_visit || rule.is_some() { total_of(&lines)? } else { total };
    confirmed(&input, &total)?;
    let mut payment = payment_of(&cal.data, &lines, pay, seats * paying)?;
    if by_visit {
        set(&mut payment, "visit", json!(true));
    } else if reached > 0 {
        set(&mut payment, "visitDates", visits["dates"].clone());
    }
    let held = str_of(&payment, "status") == Some("pending") && self_serve && !by_visit;
    let location = location_of(&cal.data, input.get("location"), &theirs_of(&ctx, db, &place, &cal.data, &contact_id, &input).await?, !self_service(&ctx))?;
    refuse_no_address(&ctx, &location)?;
    let token = self_token(&ctx, db).await?;
    let reminders = reminders_at(&ctx, &cal.data, &contact_id, phone, &occurrences, &zone).await?;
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
            booked_as: booked_as_of(&input, link.as_ref(), send_to.as_deref(), other_phone.as_deref()),
            booked_for,
            quiet: untold(&ctx, &input),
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
    let asked = asks_deposit(&input, &payment);
    let checkout = if str_of(&payment, "status") == Some("pending") { start_checkout(&ctx, &row, &input, held || asked, None).await? } else { Value::Null };
    keep_checkout(&ctx, db, &place, std::slice::from_mut(&mut row), &checkout, asked).await?;
    log_booking(&ctx, None, &Versioned { row: row.clone(), version: 1 })?;
    link_opportunity(&ctx, db, &place, &row.id, &row.contact_id, opportunity_id.as_deref(), false).await?;
    created(&ctx, &row, &cal.data, on_menu(menu.as_ref(), &cal.id), untold(&ctx, &input), false).await?;
    let reminders = first_reminders(&row)?;
    let occurrences_value = occurrences_out(&row)?;
    if let Some(seen) = with_opportunities(&ctx, db, &place, vec![row.clone()]).await?.into_iter().next() {
        row = seen;
    }
    let mut out = booking_out_at(view, &row, &[]);
    set(&mut out, "reminders", reminders);
    set(&mut out, "occurrences", Value::Array(occurrences_value));
    set(&mut out, "toPay", to_pay(&ctx, view, &row, &row.total, &checkout));
    set(&mut out, "checkout", if view.reads_given(&row) { checkout } else { Value::Null });
    set(&mut out, "visit", json!([]));
    set(&mut out, "visits", visits);
    Ok(out)
}

async fn book_visit(ctx: &Ctx, db: &Db, place: &Place, lead: &Obj, input: &Value, when: &When<'_>, view: &BookingView) -> Result<Value, Error> {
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
    let user_id = str_of(input, "userId");
    if user_id.is_some() && !services.iter().any(|s| picked_here(ctx, &s.cal.data, user_id).is_some()) {
        return Err(invalid("userId", NOT_THEIRS).into());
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
        let setting = setting_of(ctx, db, place, &s.cal.id, &s.cal.data, at, end, when.now, &[]).await?;
        let round_robin = s.cal.data.get("assignment").and_then(|a| a.get("mode")).and_then(Value::as_str) == Some("round-robin");
        let picked = picked_here(ctx, &s.cal.data, user_id);
        let order = if round_robin && picked.is_none() { Some(round_robin_order(db, place, &s.cal.id, &strings_of(s.cal.data.get("assignment").and_then(|a| a.get("userIds"))), Some(when.contact_id.as_str())).await?) } else { None };
        let teams = teams_of(&s.cal.data, picked, order.as_deref());
        let span = [Span { start: at, end }];
        let on_slots = if plan.is_empty() { slot_teams(ctx, &s.cal, &setting, &teams, &span, 1, when.path, "")? } else { teams.clone() };
        let loose = by_hand_for(ctx, &setting);
        let team = match on_slots.iter().find(|t| fits(&setting, t, at, end, 1, FitOptions::default()).ok) {
            Some(t) => Some(t.clone()),
            None if self_service(ctx) => None,
            None => by_hand_team(&setting, &loose, &teams, &span, 1, round_robin),
        };
        let Some(team) = team else { return Err(refusal(&loose, &teams, at, end, 1, when.path, teams.len() > 1, "").into()) };
        if !takes_it(&setting, picked, &team, at, end) {
            return Err(invalid("userId", CLASS_TAKEN).into());
        }
        let team = class_team(&setting, &team, at, end).unwrap_or(team);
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
    plan[0].lines.extend(when.products.iter().cloned());
    let all_lines: Vec<Value> = plan.iter().flat_map(|p| p.lines.clone()).collect();
    let whole = total_of(&all_lines)?;
    confirmed(input, &whole)?;
    let lead_cal = plan[0].cal.data.clone();
    let payment = payment_of(&lead_cal, &all_lines, str_of(input, "pay"), 1)?;
    let held = str_of(&payment, "status") == Some("pending") && self_service(ctx);
    let hold_seconds = lead_cal.get("payment").and_then(|p| p.get("holdSeconds")).and_then(Value::as_f64).unwrap_or(600.0);
    let visit_id = new_id();
    let mut made: Vec<BookingRow> = Vec::new();
    for (i, p) in plan.iter().enumerate() {
        let theirs = theirs_of(ctx, db, place, &p.cal.data, &when.contact_id, input).await?;
        let location = match location_of(&p.cal.data, input.get("location"), &theirs, !self_service(ctx)) {
            Err(_) if i > 0 => location_of(&p.cal.data, None, &theirs, false)?,
            asked => asked?,
        };
        refuse_no_address(ctx, &location)?;
        let booking_id = if i == 0 { visit_id.clone() } else { new_id() };
        let token = self_token(ctx, db).await?;
        let mut own_payment = payment.clone();
        if i > 0 {
            set(&mut own_payment, "paid", Value::Null);
            set(&mut own_payment, "due", Value::Null);
        }
        let own = [Occurrence { original_date: None, state: "booked", start: p.start, end: p.end }];
        let reminders = reminders_at(ctx, &p.cal.data, &when.contact_id, when.phone, &own, &when.zone).await?;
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
                    booked_as: booked_as_of(input, when.link, when.send_to, when.other_phone),
                    booked_for: when.booked_for.map(str::to_owned),
                    quiet: untold(ctx, input),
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
    let services = named(plan.iter().map(|p| &p.cal));
    let asked = asks_deposit(input, &payment);
    let checkout = if str_of(&payment, "status") == Some("pending") { start_checkout(ctx, &lead_row, input, held || asked, Some((&whole, &services))).await? } else { Value::Null };
    keep_checkout(ctx, db, place, &mut made, &checkout, asked).await?;
    for row in &made {
        log_booking(ctx, None, &Versioned { row: row.clone(), version: 1 })?;
        let cal = plan.iter().find(|p| p.cal.id == row.calendar_id).map_or(&lead.data, |p| &p.cal.data);
        created(ctx, row, cal, true, untold(ctx, input), false).await?;
    }
    link_opportunity(ctx, db, place, &lead_row.id, &lead_row.contact_id, str_of(input, "opportunityId"), false).await?;
    let lead_out = with_opportunities(ctx, db, place, vec![made[0].clone()]).await?.into_iter().next().unwrap_or(lead_row);
    let mut out = booking_out_at(view, &lead_out, &[]);
    set(&mut out, "occurrences", json!([]));
    set(&mut out, "toPay", to_pay(ctx, view, &made[0], &whole, &checkout));
    set(&mut out, "checkout", if view.reads_given(&made[0]) { checkout } else { Value::Null });
    set(&mut out, "visit", Value::Array(made[1..].iter().map(|row| booking_out_at(view, row, &[])).collect()));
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
    pub frees: bool,
    pub reschedules: Option<i64>,
}

impl Entry {
    pub fn placed(state: &'static str) -> Self {
        Entry { state: Some(state), start: Some(Value::Null), end: Some(Value::Null), ..Default::default() }
    }
}

pub fn with_entry(exceptions: &Value, original_date: &str, change: &Entry, now: i64) -> Value {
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
        next.shift_remove("cancelledAt");
        if state == "cancelled" {
            next.insert("cancelledAt".into(), json!(iso_ms(now)));
        }
    }
    if let Some(start) = &change.start {
        next.insert("start".into(), start.clone());
    }
    if let Some(end) = &change.end {
        next.insert("end".into(), end.clone());
    }
    if let Some(n) = change.reschedules {
        let times = moved_again(next.get("movedAt").unwrap_or(&Value::Null), n, now);
        next.insert("movedAt".into(), times);
        next.insert("reschedules".into(), json!(n));
    }
    if let Some(status) = &change.status {
        if status.as_deref() != Some("no-show") {
            next.shift_remove("noShowAt");
        } else if change.frees && next.get("noShowAt").is_none() {
            next.insert("noShowAt".into(), json!(iso_ms(now)));
        }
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

async fn still_free(ctx: &Ctx, db: &Db, place: &Place, row: &BookingRow, now: i64) -> Result<bool, Error> {
    let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let mut keys = vec![cal.id.clone()];
    keys.extend(row.user_ids.iter().cloned());
    keys.extend(row.resource_ids.iter().cloned());
    lock_keys(db, &keys).await?;
    let setting = setting_for(ctx, db, place, &cal.id, &cal.data, row.start_at, row.end_at, now, std::slice::from_ref(&row.id)).await?;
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

async fn moved_since(ctx: &Ctx, db: &Db, place: &Place, row: &BookingRow, input: &Value) -> Result<bool, Error> {
    let Some(shown) = str_of(input, "shownStart").and_then(madops_base::js::date_parse) else { return Ok(false) };
    let start = match visit_rows(db, place, row).await?.iter().flatten().next() {
        Some(first) => first.start_at,
        None => change_start(row, str_of(input, "occurrenceDate"), ctx.now())?,
    };
    Ok(shown != start)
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

#[allow(clippy::too_many_arguments)]
fn refuse_late(ctx: &Ctx, cal: &Value, row: &BookingRow, date: Option<&str>, (start, end): (i64, i64), now: i64, what: &str) -> Result<(), ToolError> {
    let named = date.and_then(|date| occurrence_of(&row.occurrence_source(), Some(date)).ok().flatten());
    let over = named.map_or(row.status == "showed", |o| o.status == "showed") || end <= now;
    if over && what == "moved" && open_slots_only(ctx) {
        return Err(forbidden("Nothing moved: this appointment is over.", None));
    }
    if self_service(ctx) { refuse_past_cut_off(cal, start, now, what) } else { Ok(()) }
}

fn service_error(name: &str, error: Error) -> Error {
    match error {
        Error::Tool(e) => for_service(name, e).into(),
        other => other,
    }
}

async fn within_self_service(ctx: &Ctx, db: &Db, place: &Place, row: &BookingRow, now: i64, what: &str, occurrence_date: Option<&str>) -> Result<(), Error> {
    if open_slots_only(ctx) && row.visit_id.is_some() && row.status == "showed" {
        return Err(invalid("id", "This appointment is over.").into());
    }
    if !open_slots_only(ctx) {
        return Ok(());
    }
    let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let start = change_start(row, occurrence_date, now)?;
    match refuse_late(ctx, &cal.data, row, occurrence_date, (start, start + row.end_at - row.start_at), now, what) {
        Ok(()) => Ok(()),
        Err(error) if row.visit_id.is_some() => Err(for_service(cal.str("name").unwrap_or(""), error).into()),
        Err(error) => Err(error.into()),
    }
}

async fn token_booking(db: &Db, place: &Place, id: &str, token: Option<&str>, lock: bool) -> Result<Versioned, Error> {
    let refused = || -> Error { ToolError::new(ErrorCode::Unauthenticated, "This link does not open that booking.").into() };
    let found = rows(db, "SELECT public_token FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
    let held = found.first().map(|r| r.str("public_token"));
    match (token, held) {
        (Some(token), Some(Some(held))) if held == token => {}
        _ => return Err(refused()),
    }
    let versions = if lock { lock_records(db, place, &[id.to_owned()]).await? } else { Default::default() };
    if booking_trashed(db, place, id).await? || erased_among(db, place, &[id.to_owned()]).await?.contains(id) {
        return Err(refused());
    }
    let Some(row) = load_booking(db, place, id).await? else { return Err(not_found().into()) };
    Ok(Versioned { row, version: versions.get(id).copied().unwrap_or(1) })
}

async fn answer_of(ctx: &Ctx, db: &Db, place: &Place, view: &BookingView, row: &BookingRow, notes_id: &str) -> Result<Value, Error> {
    let notes = notes_of(db, place, &[notes_id.to_owned()]).await?;
    let out = with_opportunities(ctx, db, place, vec![row.clone()]).await?.into_iter().next().unwrap_or_else(|| row.clone());
    let mut answer = booking_out_at(view, &out, notes_for(&notes, notes_id));
    set(&mut answer, "occurrences", Value::Array(occurrences_out(row)?));
    Ok(answer)
}

pub async fn visit_calendars(db: &Db, place: &Place, visit: &[BookingRow]) -> Result<HashMap<String, Obj>, Error> {
    let mut cals: HashMap<String, Obj> = HashMap::new();
    for r in visit {
        if !cals.contains_key(&r.calendar_id) {
            cals.insert(r.calendar_id.clone(), get_object(db, place, kinds::CALENDAR, &r.calendar_id, Find { lock: false, trash: true }).await?);
        }
    }
    Ok(cals)
}

pub async fn keep_change(ctx: &Ctx, db: &Db, place: &Place, before: &Versioned, mut next: BookingRow, told: Vec<Value>) -> Result<Versioned, Error> {
    let now = ctx.now();
    next.notices = Value::Array(with_notices(&next.notices, told, now));
    let saved = update_booking(db, place, &next, now).await?;
    log_booking(ctx, Some(before), &saved)?;
    recheck_clashes_elsewhere(ctx, db, place, &timed(&before.row), now).await?;
    Ok(saved)
}

#[allow(clippy::too_many_arguments)]
async fn move_visit(ctx: &Ctx, db: &Db, place: &Place, view: &BookingView, row: &BookingRow, visit: &[BookingRow], input: &Value, proven_by: Option<&'static str>) -> Result<Value, Error> {
    let now = ctx.now();
    let mut answer = row.clone();
    let ids: Vec<String> = visit.iter().map(|r| r.id.clone()).collect();
    let versions = lock_records(db, place, &ids).await?;
    let parts = moving(ctx, db, place, visit).await?;
    lock_keys(db, &moving_keys(&parts)).await?;
    let anchor = visit_anchor(row, visit);
    let asked_zone = str_of(input, "timeZone").map_or_else(|| anchor.time_zone.clone(), str::to_owned);
    let start_at = start_of(input, &asked_zone)?;
    let (start, path) = (start_at.at, start_at.path);
    let zone = kept_zone(ctx, anchor, asked_zone);
    let by = start - anchor.start_at;
    if by == 0 && zone == anchor.time_zone {
        return Ok(kept(ctx, answer_of(ctx, db, place, view, row, &row.id).await?));
    }
    let keeps = keeps_time(ctx, "visit");
    struct Planned<'a> {
        was: &'a BookingRow,
        cal: &'a Obj,
        start: i64,
        end: i64,
        team: Team,
    }
    let ends = parts.iter().map(|part| part.row.end_at).max().unwrap_or(now);
    let mut plan: Vec<Planned> = Vec::new();
    for (i, Moving { row: r, cal, teams }) in parts.iter().enumerate() {
        let s = r.start_at + by;
        let e = r.end_at + by;
        let checked: Result<Team, Error> = async {
            refuse_late(ctx, &cal.data, r, None, (r.start_at, ends), now, "moved")?;
            let setting = by_hand_for(ctx, &setting_of(ctx, db, place, &cal.id, &cal.data, s, e, now, &ids).await?);
            let offered = if i == 0 { slot_teams(ctx, cal, &setting, teams, &[Span { start: s, end: e }], r.seats, path, &keeps)? } else { teams.clone() };
            let team = mover_free(&setting, &offered, s, e, r.seats, path, &keeps)?;
            let occurrence = Occurrence { original_date: None, state: "booked", start: s, end: e };
            refuse_double_booking(ctx, db, place, &cal.id, (&r.contact_id, r.booked_for.as_deref()), &[occurrence], &ids, path, taken_on_move(ctx, cal, path, &keeps)).await?;
            Ok(team)
        }
        .await;
        match checked {
            Ok(team) => plan.push(Planned { was: r, cal, start: s, end: e, team }),
            Err(error) => return Err(service_error(cal.str("name").unwrap_or(""), error)),
        }
    }
    let services: Vec<_> = plan.iter().map(|p| (&p.cal.data, vec![item(&None, Some(p.start), Some(p.was.start_at))])).collect();
    let quiet = untold(ctx, input);
    let notices = visit_notices("moved", row.visit_id.as_deref().unwrap_or(&row.id), &services, quiet);
    for (p, notice) in plan.iter().zip(notices) {
        let notice = hushed(notice, quiet, "moved", p.start);
        let own = [Occurrence { original_date: None, state: "booked", start: p.start, end: p.end }];
        let fresh = reminders_at(ctx, &p.cal.data, &row.contact_id, None, &own, &zone).await?;
        let mut next = p.was.clone();
        next.user_ids = p.team.user_ids.clone();
        next.resource_ids = p.team.resource_ids.clone();
        next.start_at = p.start;
        next.end_at = p.end;
        next.time_zone = zone.clone();
        next.count_move(now);
        keep_moved_from(ctx, &p.cal.data, &mut next, std::iter::once((None, p.was.start_at, p.start)));
        let mut reminders = remove_reminders(&p.was.reminder_list(), None, "The booking moved.");
        reminders.extend(fresh);
        next.reminders = Value::Array(reminders);
        let before = Versioned { row: p.was.clone(), version: versions.get(&p.was.id).copied().unwrap_or(1) };
        let saved = keep_change(ctx, db, place, &before, next, notice).await?;
        moved_event(ctx, p.was, &saved.row, &p.cal.data, &Moved { quiet, date: None, start: p.start, end: p.end, previous_start: p.was.start_at }, proven_by, 1).await?;
        if p.was.id == row.id {
            answer = saved.row;
        }
    }
    answer_of(ctx, db, place, view, &answer, &answer.id).await
}

struct PaidVisit {
    all: Vec<BookingRow>,
    payer: Option<BookingRow>,
    stays: bool,
}

fn attended(visit: &[BookingRow]) -> bool {
    visit.iter().any(|r| r.status == "showed" || r.status == "no-show")
}

async fn paid_visit(db: &Db, place: &Place, cancelling: &[BookingRow]) -> Result<Option<PaidVisit>, Error> {
    let Some(visit_id) = cancelling.first().filter(|r| r.recurrence.is_none()).and_then(|r| r.visit_id.as_deref()) else { return Ok(None) };
    let all = whole_visit(db, place, visit_id).await?;
    let going: Vec<&str> = cancelling.iter().map(|r| r.id.as_str()).collect();
    let payer = cancelling.iter().find(|r| r.id == visit_id).or_else(|| all.iter().find(|r| r.id == visit_id)).cloned();
    let still_on = all.iter().any(|r| !going.contains(&r.id.as_str()) && r.status != "cancelled");
    Ok(Some(PaidVisit { payer, stays: attended(&all) || still_on, all }))
}

async fn cancel_payments(ctx: &Ctx, db: &Db, place: &Place, cancelling: &[BookingRow], whole_class: bool, refund: bool) -> Result<HashMap<String, Value>, Error> {
    let mut left: HashMap<String, Value> = cancelling.iter().map(|r| (r.id.clone(), r.payment.clone())).collect();
    let Some(PaidVisit { all, payer, stays }) = paid_visit(db, place, cancelling).await? else {
        for r in cancelling {
            let (payment, _) = refund_if_due(ctx, db, place, r, whole_class, refund).await?;
            left.insert(r.id.clone(), payment);
        }
        return Ok(left);
    };
    if refund && stays {
        return Err(invalid("refund", "Some of this visit was attended or stays booked, so its payment isn't refunded with the cancel. Leave refund out, and refund a part of the payment in Payments.").into());
    }
    let Some(payer) = payer.filter(|_| !stays) else { return Ok(left) };
    let (paid, changed) = refund_if_due(ctx, db, place, &payer, whole_class, refund).await?;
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
    let others: Vec<&BookingRow> = all.iter().filter(|r| !cancelling.iter().any(|c| c.id == r.id)).collect();
    let versions = lock_records(db, place, &others.iter().map(|r| r.id.clone()).collect::<Vec<_>>()).await?;
    for r in others {
        let mut next = r.clone();
        next.payment = follows(r);
        let saved = update_booking(db, place, &next, ctx.now()).await?;
        log_booking(ctx, Some(&Versioned { row: r.clone(), version: versions.get(&r.id).copied().unwrap_or(1) }), &saved)?;
    }
    Ok(left)
}

pub async fn back_with_class(ctx: &Ctx, db: &Db, place: &Place, cal: &Value, row: &BookingRow, on: Option<&OccurrenceRead>, going: &[BookingRow]) -> Result<Option<(f64, String)>, Error> {
    let (payer, part) = if let Some(on) = on {
        let Some(money) = money_of_dates(cal, row, std::slice::from_ref(on), true, ctx.now())?.filter(|money| money.back > 0.0) else { return Ok(None) };
        (row.clone(), Some(money.back))
    } else {
        let payer = match paid_visit(db, place, going).await? {
            Some(visit) => visit.payer.filter(|_| !visit.stays),
            None => Some(row.clone()),
        };
        let Some(payer) = payer else { return Ok(None) };
        let cal = get_object(db, place, kinds::CALENDAR, &payer.calendar_id, Find { lock: false, trash: true }).await?;
        if refund_hours(&cal.data, &payer, None, payer.start_at, true, ctx.now()).is_none() {
            return Ok(None);
        }
        (payer, None)
    };
    let currency = str_of(&payer.payment["paid"], "currency").unwrap_or("").to_owned();
    let mut unfound = amount_micros(payer.payment.get("paid")).unwrap_or(0.0);
    let (mut back, mut left) = (0.0, part.unwrap_or(0.0));
    for id in strings_of(payer.payment.get("paymentIds")).iter().rev() {
        let mut asked = json!({ "id": id, "refund": {} });
        let Some(mut payment) = ctx.tools().call("payments.payments.get", asked.clone()).await?.answered_or(&[ErrorCode::Forbidden, ErrorCode::NotFound])? else {
            return Ok(Some((part.unwrap_or_else(|| held(&payer)), currency)));
        };
        unfound -= amount_micros(payment.get("amount")).unwrap_or(0.0);
        if part.is_some() {
            let some = amount_micros(payment.get("refundable")).unwrap_or(0.0).min(left);
            if some <= 0.0 || payment["byHand"] == true {
                continue;
            }
            left -= some;
            asked["refund"] = json!({ "amount": money(some, &currency) });
            payment = ctx.tools().call("payments.payments.get", asked).await?.into_result().map_err(pass_on)?;
        }
        back += amount_micros(payment.get("refundSum")).unwrap_or(0.0);
    }
    back += if part.is_some() { left } else { unfound.max(0.0) };
    Ok((back > 0.0).then_some((back, currency)))
}

#[allow(clippy::too_many_arguments)]
async fn cancel_visit(ctx: &Ctx, db: &Db, place: &Place, view: &BookingView, row: &BookingRow, visit: &[BookingRow], reason: Option<&str>, proven_by: Option<&'static str>, whole_class: bool, refund: bool, quiet: bool) -> Result<Value, Error> {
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
    let payments = cancel_payments(ctx, db, place, visit, whole_class, refund).await?;
    let visit_id = row.visit_id.clone().unwrap_or_else(|| row.id.clone());
    if visit.iter().any(unpaid) {
        close_checkout(ctx, &visit_id, CLOSE_CHECKOUT).await?;
    }
    let services: Vec<_> = plan.iter().map(|(was, cal)| (&cal.data, vec![item(&None, None, Some(was.start_at))])).collect();
    let quiet = quiet || visit.iter().all(|r| r.status == "held");
    for ((was, cal), notice) in plan.iter().zip(visit_notices("cancelled", &visit_id, &services, quiet)) {
        let notice = hushed(notice, quiet, "cancelled", was.start_at);
        let mut next = (*was).clone();
        next.status = "cancelled".into();
        next.cancelled_at = Some(now);
        next.hold_expires_at = None;
        next.reminders = Value::Array(remove_reminders(&was.reminder_list(), None, "The booking was cancelled."));
        next.payment = payments.get(&was.id).cloned().unwrap_or_else(|| was.payment.clone());
        let before = Versioned { row: (*was).clone(), version: versions.get(&was.id).copied().unwrap_or(1) };
        let saved = keep_change(ctx, db, place, &before, next, notice).await?;
        cancelled_event(ctx, was, &cal.data, None, was.start_at, reason, proven_by, 1, quiet).await?;
        if was.id == row.id {
            answer = saved.row;
        }
    }
    if let Some(payer) = keep_visit_due(ctx, db, place, &visit_id).await?.filter(|p| p.id == answer.id) {
        answer = payer;
    }
    answer_of(ctx, db, place, view, &answer, &answer.id).await
}

fn said_if_cancelled(paid: Option<&PaidSoFar>, refunds: bool) -> Value {
    let some = |micros: f64, p: &PaidSoFar| if micros > 0.0 { money(micros, &p.currency) } else { Value::Null };
    let said = |p: &PaidSoFar| {
        let (back, left) = if refunds { (p.back, 0.0) } else { (0.0, p.back) };
        json!({ "amount": money(p.kept, &p.currency), "deposit": p.deposit, "refunded": back >= p.kept, "back": some(back, p), "leftToRefund": some(left, p), "refundable": p.refundable && refunds, "ofAPlace": p.of_a_place, "extra": some(p.extra, p) })
    };
    paid.map_or(Value::Null, said)
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut view = crate::tools::common::booking_view(&ctx).await?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = visible_booking(&ctx, db, &place, str_of(&input, "id").unwrap_or(""), false).await?.row;
    if booking_trashed(db, &place, &row.id).await? {
        return Err(not_found().into());
    }
    let contacts = booked_contacts(&ctx, db, &place, std::slice::from_ref(&row)).await?;
    view.mine = contacts.keys().cloned().collect();
    let view = &view;
    let notes = notes_of(db, &place, std::slice::from_ref(&row.id)).await?;
    let out = with_opportunities(&ctx, db, &place, vec![row.clone()]).await?.into_iter().next().unwrap_or_else(|| row.clone());
    let whole = with_other_phone(&ctx, view, &out, booking_out_at(view, &out, notes_for(&notes, &row.id)));
    let mut answer = match str_of(&input, "occurrenceDate") {
        None => whole,
        Some(date) => occurrence_out(&whole, &named_occurrence(&row, date)?),
    };
    let payer = row.visit_id.as_deref().unwrap_or(&row.id);
    if view.amounts && (payer == row.id || booking_trashed(db, &place, payer).await? || visible_booking(&ctx, db, &place, payer, false).await.is_ok()) {
        set(&mut answer, "rest", rest_to_pay(db, &place, &row, ctx.now()).await?);
    }
    set(&mut answer, "occurrences", Value::Array(occurrences_out(&row)?));
    set(&mut answer, "contact", json!(contacts.get(&row.id)));
    let paid = if view.amounts && row.status != "cancelled" { money_if_cancelled(db, &place, &row, visit_rows(db, &place, &row).await?.as_deref(), ctx.now()).await? } else { None };
    let paid = as_payments_has(&ctx, paid).await?;
    let refunds = paid.is_some() && may_do(&ctx, &place, "payments", RoleAction::Refund).await?;
    if let Some(date) = str_of(&input, "occurrenceDate").filter(|_| paid.is_some()) {
        let cal = get_object(db, &place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
        let on = Some(named_occurrence(&row, date)?).filter(|o| !o.cancelled);
        let (alone, from_here) = on.map(|o| money_from_date(&cal.data, &row, paid.as_ref(), &o, ctx.now())).transpose()?.unwrap_or_default();
        set(&mut answer, "ifThisCancelled", said_if_cancelled(alone.as_ref(), refunds));
        set(&mut answer, "ifFollowingCancelled", said_if_cancelled(from_here.as_ref(), refunds));
    }
    set(&mut answer, "ifCancelled", said_if_cancelled(paid.as_ref(), refunds));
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
            return Err(invalid("userId", NOT_THEIRS).into());
        }
    }
    let made = series_rule_of(&r, input.get("exceptDates"), start, end, &cal.data);
    let parsed = SeriesRule::from_value(&made).ok_or_else(|| Error::other("a series rule did not read back"))?;
    let occurrences = series_occurrences(&parsed, &[])?;
    let (Some(first), Some(last)) = (occurrences.first(), occurrences.last()) else { return Err(invalid("recurrence", "The rule gives no dates.").into()) };
    let seats = if num(cal.data.get("seats")) > 1.0 { input.get("seats").and_then(Value::as_f64).map_or(1, |s| s as i64) } else { 1 };
    let setting = setting_of(&ctx, db, &place, &cal.id, &cal.data, first.start, last.end, ctx.now(), &[]).await?;
    let loose = by_hand_for(&ctx, &setting);
    let round_robin = cal.data.get("assignment").and_then(|a| a.get("mode")).and_then(Value::as_str) == Some("round-robin");
    let order = if round_robin && user_id.is_none() { Some(round_robin_order(db, &place, &cal.id, &pool_ids, None).await?) } else { None };
    let teams = teams_of(&cal.data, user_id, order.as_deref());
    let clash: Vec<bool> = occurrences.iter().map(|o| clashes(&loose, &teams, o, seats)).collect();
    let free: Vec<Span> = occurrences.iter().zip(&clash).filter(|(_, clash)| !**clash).map(|(o, _)| Span { start: o.start, end: o.end }).collect();
    let on_hours = teams.iter().find(|t| free.iter().all(|o| fits(&setting, t, o.start, o.end, seats, FitOptions::default()).ok)).cloned();
    let taking = on_hours.or_else(|| by_hand_team(&setting, &loose, &teams, &free, seats, order.is_some())).map_or_else(|| teams.clone(), |t| vec![t]);
    let closed: Vec<bool> = occurrences.iter().map(|o| !taking.is_empty() && taking.iter().all(|t| closed_on(&setting, t, o.start, o.end))).collect();
    let count_closed = input.get("onClosedDays") == Some(&Value::Bool(true)) || clash.iter().zip(&closed).all(|(clash, closed)| *clash || *closed);
    let taken: Vec<visits::Class> = occurrences.iter().zip(clash.iter().zip(&closed)).filter(|(_, (clash, closed))| !**clash && (count_closed || !**closed)).map(|(o, _)| (o.original_date.clone(), o.start)).collect();
    let mut lines = service_line(&cal.data, seats);
    let by_visit = match str_of(&input, "contactId") {
        Some(contact_id) if !taken.is_empty() => {
            visible_record(&ctx, &place, contact_id, VisibleOptions { lock: false, trash: false }).await?;
            visits::reach(&ctx, &cal, contact_id, seats, &taken).await?
        }
        _ => Vec::new(),
    };
    let to_pay = (taken.len() - by_visit.len()) as i64;
    let each = lines.first().filter(|_| to_pay > 0).map_or(Value::Null, |line| line["amount"].clone());
    if to_pay == 0 {
        lines.clear();
    }
    price_each(&mut lines, taken.len() as i64, to_pay);
    let payment = payment_of(&cal.data, &lines, None, seats * to_pay)?;
    let out: Vec<Value> = occurrences
        .iter()
        .zip(clash.iter().zip(&closed))
        .map(|(o, (clash, closed))| json!({ "originalDate": o.original_date.clone().unwrap_or_default(), "start": iso_ms(o.start), "end": iso_ms(o.end), "clash": clash, "closed": closed, "visit": by_visit.contains(&o.original_date) }))
        .collect();
    Ok(json!({ "occurrences": out, "each": each, "total": total_of(&lines)?, "due": payment["due"] }))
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

fn asked_of(input: &Value) -> Value {
    let mut out = Map::new();
    if let Value::Object(map) = input {
        for (k, v) in map {
            if !["code", "token"].contains(&k.as_str()) {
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

struct Moving {
    row: BookingRow,
    cal: Obj,
    teams: Vec<Team>,
}

async fn moving(ctx: &Ctx, db: &Db, place: &Place, visit: &[BookingRow]) -> Result<Vec<Moving>, Error> {
    let mut parts = Vec::new();
    for row in visit {
        let mut cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
        let own = Team { user_ids: row.user_ids.clone(), resource_ids: row.resource_ids.clone() };
        let mut teams = teams_given(&cal.data, &own, row.recurrence.is_some() || own.resource_ids.is_empty());
        let gone = self_service(ctx) && !gone_from(db, place, &row.user_ids).await?.is_empty();
        if row.recurrence.is_none() && (gone || is_class(&cal.data)) {
            only_who_is_here(db, place, &mut cal.data).await?;
            let mut theirs = teams_of(&cal.data, None, None);
            theirs.sort_by_key(|t| *t != own);
            if gone || !theirs.is_empty() {
                teams = theirs;
            }
        }
        cal.data = also_booking(&cal.data, &Team { resource_ids: Vec::new(), ..own });
        parts.push(Moving { row: row.clone(), cal, teams });
    }
    Ok(parts)
}

fn moving_keys(parts: &[Moving]) -> Vec<String> {
    parts.iter().flat_map(|p| std::iter::once(&p.cal.id).chain(p.teams.iter().flat_map(|t| t.user_ids.iter().chain(&t.resource_ids)))).cloned().collect()
}

async fn slots_to_move(input: &Value, ctx: &Ctx, db: &Db, place: &Place, id: &str) -> Result<Value, Error> {
    let row = if is_visitor(ctx) { token_booking(db, place, id, str_of(input, "token"), false).await? } else { visible_booking(ctx, db, place, id, false).await? }.row;
    let visit = visit_rows(db, place, &row).await?.unwrap_or_else(|| vec![row.clone()]);
    let parts = moving(ctx, db, place, &visit).await?;
    let Some(first) = parts.first() else { return Err(not_found().into()) };
    let (zone, from, to) = slot_range(input, &first.cal)?;
    let now = ctx.now();
    let ids: Vec<String> = visit.iter().map(|r| r.id.clone()).collect();
    let anchor = visit_anchor(&row, &visit);
    let (mut start, mut end, mut first_start, mut first_end) = (anchor.start_at, anchor.end_at, first.row.start_at, first.row.end_at);
    let mut others: Vec<Occurrence> = Vec::new();
    if row.recurrence.is_some() {
        let Some(date) = str_of(input, "occurrenceDate") else { return Err(invalid("occurrenceDate", "Name the occurrence to move with occurrenceDate.").into()) };
        let named = named_occurrence(&row, date)?;
        (start, end, first_start, first_end) = (named.start, named.end, named.start, named.end);
        others = occurrences_of(&source_of_row(&row), None)?.into_iter().filter(|o| o.original_date.as_deref() != Some(date) && o.state != "cancelled").collect();
    }
    let lead = start - first_start;
    let (from, to) = (from - lead, to - lead);
    let minutes = (first_end - first_start) / MINUTE;
    let setting = setting_of(ctx, db, place, &first.cal.id, &first.cal.data, from, to + minutes * MINUTE, now, &ids).await?;
    let mut found = slots(&setting, &first.teams, from, to, minutes, first.row.seats)?;
    for p in &parts[1..] {
        keep_followed(ctx, db, place, &mut found, p.row.start_at - first_start, &p.cal, None, &p.teams, (p.row.end_at - p.row.start_at) / MINUTE, p.row.seats, &ids).await?;
    }
    found.retain(|slot| slot.start != first_start && !others.iter().any(|o| o.start < slot.end && slot.start < o.end));
    for slot in found.iter_mut().filter(|_| lead != 0) {
        slot.team = Team::default();
        slot.start += lead;
        slot.end = slot.start + (end - start);
    }
    let mut out = slots_out(&found, &first.cal, &zone, &narrowed_by(&setting, &first.teams, from, to));
    tell_hours(&mut out, input, &zone, &setting, &first.teams, lead, minutes * MINUTE)?;
    Ok(out)
}

fn mover_free(setting: &Setting, teams: &[Team], start: i64, end: i64, seats: i64, path: &str, keeps: &str) -> Result<Team, Error> {
    let several = teams.iter().any(|t| t.user_ids != teams[0].user_ids);
    let Some(free) = teams.iter().find(|t| fits(setting, t, start, end, seats, FitOptions::default()).ok) else { return Err(refusal(setting, teams, start, end, seats, path, several, keeps).into()) };
    Ok(class_team(setting, free, start, end).unwrap_or_else(|| free.clone()))
}

async fn reschedule(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (quiet, before) = (untold(&ctx, &input), stood(&ctx, &input).await?);
    let out = reschedule_booking(input, &ctx).await?;
    let out = with_told(&ctx, "moved", quiet, before, out).await?;
    Ok(visitor_answer(&ctx, out))
}

async fn reschedule_booking(input: Value, ctx: &Ctx) -> Result<Value, Error> {
    let view = &crate::tools::common::booking_view(ctx).await?;
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let place = &place;
    let now = ctx.now();
    let id = str_of(&input, "id").unwrap_or("").to_owned();
    let occurrence_date = str_of(&input, "occurrenceDate");
    let series_starts_at = str_of(&input, "seriesStartsAt");
    let asked_scope = str_of(&input, "scope");
    lock_visit(db, place, &id).await?;
    let found = if is_visitor(ctx) { token_booking(db, place, &id, str_of(&input, "token"), true).await? } else { visible_booking(ctx, db, place, &id, true).await? };
    let visit = visit_rows(db, place, &found.row).await?;
    if visit.is_none() {
        let on = occurrence_date.filter(|_| asked_scope != Some("all"));
        within_self_service(ctx, db, place, &found.row, now, "moved", on).await?;
    }
    let before = found;
    let row = before.row.clone();
    if visit.is_none() && row.status == "cancelled" {
        return Err(invalid("id", "This booking is cancelled, so it cannot move.").into());
    }
    let mut proven_by: Option<&'static str> = None;
    if ctx.tenant.principal.kind == PrincipalKind::LiveAiAgent {
        proven_by = require_verified(ctx, Some(&row.contact_id), row.made_by_agent.as_deref(), Some(row.created_at), str_of(&input, "code"), json!({ "tool": "calendars.bookings.reschedule", "input": asked_of(&input) })).await?;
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
    let given = given_team(ctx, db, place, &input, &row, visit.is_some()).await?;
    if let Some(visit) = &visit {
        if let Some(date) = occurrence_date {
            named_occurrence(&row, date)?;
        }
        return move_visit(ctx, db, place, view, &row, visit, &input, proven_by).await;
    }
    let mut parts = moving(ctx, db, place, std::slice::from_ref(&row)).await?;
    if let (Some(team), Some(part)) = (&given, parts.first_mut()) {
        part.teams = teams_given(&part.cal.data, team, input.get("resourceIds").is_some());
        part.cal.data = also_booking(&part.cal.data, team);
    }
    lock_keys(db, &moving_keys(&parts)).await?;
    let Some(Moving { cal, teams, .. }) = parts.pop() else { return Err(not_found().into()) };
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
                    exceptions = with_entry(&row.exceptions_raw, named.original_date.as_deref().unwrap_or(""), &Entry::placed("kept"), now);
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
            return Ok(kept(ctx, answer_of(ctx, db, place, view, &row, &row.id).await?));
        }
        for m in &moves {
            refuse_late(ctx, &cal.data, &row, m.was.original_date.as_deref(), (m.was.start, m.was.end), now, "moved")?;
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
        refuse_double_booking(ctx, db, place, &cal.id, (&row.contact_id, row.booked_for.as_deref()), &times, std::slice::from_ref(&row.id), path, taken_on_move(ctx, &cal, path, &keeps)).await?;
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
        refuse_double_booking(ctx, db, place, &cal.id, (&row.contact_id, row.booked_for.as_deref()), &[Occurrence { original_date: None, state: "booked", start, end }], std::slice::from_ref(&row.id), path, taken_on_move(ctx, &cal, path, &keeps)).await?;
        let exceptions = with_entry(
            &row.exceptions_raw,
            date,
            &Entry { state: Some("moved"), start: Some(json!(iso_ms(start))), end: Some(json!(iso_ms(end))), reschedules: Some(old.reschedules + 1), ..Default::default() },
            now,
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
        let stays = start == row.start_at && zone == row.time_zone;
        if stays && given.is_none() {
            return Ok(kept(ctx, answer_of(ctx, db, place, view, &row, &row.id).await?));
        }
        let keeps = keeps_time(ctx, "booking");
        let setting = by_hand_for(ctx, &setting_of(ctx, db, place, &cal.id, &cal.data, start, end, now, std::slice::from_ref(&row.id)).await?);
        let offered = slot_teams(ctx, &cal, &setting, &teams, &[Span { start, end }], row.seats, path, &keeps)?;
        let team = mover_free(&setting, &offered, start, end, row.seats, path, &keeps)?;
        refuse_double_booking(ctx, db, place, &cal.id, (&row.contact_id, row.booked_for.as_deref()), &[Occurrence { original_date: None, state: "booked", start, end }], std::slice::from_ref(&row.id), path, taken_on_move(ctx, &cal, path, &keeps)).await?;
        if stays {
            let saved = hand_over(ctx, db, place, &cal, &before, &team).await?;
            return answer_of(ctx, db, place, view, &saved.row, &row.id).await;
        }
        moves = occurrences_read(&row.occurrence_source(), None)?.into_iter().take(1).map(|was| Move { was, now: Occurrence { original_date: None, state: "booked", start, end } }).collect();
        next = row.clone();
        next.user_ids = team.user_ids;
        next.resource_ids = team.resource_ids;
        next.start_at = start;
        next.end_at = end;
        next.time_zone = zone.clone();
    }
    let again: Vec<&Move> = moves.iter().filter(|m| m.now.start > now && OUTCOME_STATUSES.contains(&m.was.status.as_str())).collect();
    for m in &again {
        match &m.was.original_date {
            Some(date) => {
                let own = (series_status_at(&row.status, m.was.index) != "booked").then(|| "booked".to_owned());
                next.set_exceptions(with_entry(&next.exceptions_raw, date, &Entry { status: Some(own), ..Default::default() }, now));
            }
            None => {
                next.status = "booked".into();
                next.set_exceptions(json!([]));
            }
        }
    }
    next.count_move(now);
    let starts = std::iter::once((None, row.start_at, next.start_at));
    keep_moved_from(ctx, &cal.data, &mut next, moves.iter().filter(|m| m.was.original_date.is_some()).map(|m| (m.was.original_date.clone(), m.was.start, m.now.start)).chain(starts));
    let now_times: Vec<Occurrence> = moves.iter().map(|m| m.now.clone()).collect();
    let fresh = reminders_at(ctx, &cal.data, &row.contact_id, None, &now_times, &next.time_zone).await?;
    let was_starts: Vec<i64> = moves.iter().map(|m| m.was.start).collect();
    let mut reminders = remove_reminders(&row.reminder_list(), if row.recurrence.is_some() { Some(&was_starts) } else { None }, "The booking moved.");
    reminders.extend(fresh);
    next.reminders = Value::Array(reminders);
    let whole = row.recurrence.is_some() && scope == "all";
    let handed = next.user_ids != row.user_ids && !row.user_ids.is_empty();
    let items = moves.iter().map(|m| item(&m.now.original_date, Some(m.now.start), Some(m.was.start))).collect();
    let notice = change_notice(&cal.data, "moved", items, &[("whole", whole.then(|| json!(true))), ("handed", handed.then(|| json!(true)))]);
    let quiet = untold(ctx, &input);
    let notice = hushed(notice, quiet, "moved", next.start_at);
    next.notices = Value::Array(with_notices(&row.notices, notice, now));
    if row.recurrence.is_some() && !again.is_empty() {
        next.notices = keep_occurrence_follow_ups(db, place, &row, &next, now).await?;
    }
    visits::follow(ctx, &row, &next, false).await?;
    let saved = update_booking(db, place, &next, ctx.now()).await?;
    log_booking(ctx, Some(&before), &saved)?;
    if saved.row.status != row.status {
        keep_follow_up(db, place, &saved.row, now).await?;
    }
    for m in &again {
        status_changed(ctx, &row, &m.was.status, "booked", m.was.original_date.as_deref(), m.now.start, quiet.then(|| ("tellContact", json!(false))));
    }
    recheck_clashes_elsewhere(ctx, db, place, &timed(&row), ctx.now()).await?;
    let lead = moves.iter().min_by_key(|m| m.was.start);
    let told: Vec<(Option<String>, i64, i64, i64)> = if whole {
        vec![(None, lead.map_or(saved.row.start_at, |l| l.now.start), lead.map_or(saved.row.end_at, |l| l.now.end), lead.map_or(row.start_at, |l| l.was.start))]
    } else {
        moves.iter().map(|m| (m.now.original_date.clone(), m.now.start, m.now.end, m.was.start)).collect()
    };
    for (i, (date, start, end, previous_start)) in told.iter().enumerate() {
        moved_event(ctx, &row, &saved.row, &cal.data, &Moved { quiet, date: date.as_deref(), start: *start, end: *end, previous_start: *previous_start }, proven_by, if i == 0 { told.len() } else { 0 }).await?;
    }
    answer_of(ctx, db, place, view, &saved.row, &row.id).await
}

async fn cancel(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (quiet, before) = (untold(&ctx, &input), stood(&ctx, &input).await?);
    let change = if input.get("keepSeats").is_some() { "fewer" } else { "cancelled" };
    let out = cancel_booking(input, &ctx, None).await?;
    let out = with_told(&ctx, change, quiet, before, out).await?;
    Ok(visitor_answer(&ctx, out))
}

fn keep_paying(row: &BookingRow, keep: i64) -> (BookingRow, f64) {
    let gone = (row.seats - keep) as f64;
    let mut next = row.clone();
    next.seats = keep;
    let Some(line) = next.lines.as_array_mut().and_then(|lines| lines.iter_mut().find(|l| l["kind"] == "service" || !l["units"].is_null())) else { return (next, 0.0) };
    let currency = str_of(&line["amount"], "currency").unwrap_or("").to_owned();
    let each = (amount_micros(line.get("amount")).unwrap_or(0.0) / row.seats as f64).trunc();
    line["amount"] = money(each * keep as f64, &currency);
    if !line["units"].is_null() {
        let name = str_of(line, "name").unwrap_or("").replacen(&format!("{} × ", row.seats), &if keep > 1 { format!("{keep} × ") } else { String::new() }, 1);
        line["name"] = json!(name);
        line["units"] = json!(keep);
    }
    let total = amount_micros(Some(&row.total)).unwrap_or(0.0);
    next.total = if row.total.is_null() { Value::Null } else { money(total - each * gone, &currency) };
    let price = each * gone;
    let back = part_of(row, amount_micros(row.payment.get("due")).unwrap_or(0.0), price, amount_micros(row.payment.get("depositEach")).unwrap_or(0.0) * gone).1;
    gift_known(&mut next, row);
    ask_for_what_is_on(&mut next, coupon_on(row, price), change_on(row, price));
    (next, back)
}

fn part_of(row: &BookingRow, owed: f64, price: f64, deposit: f64) -> (f64, f64) {
    if !was_paid(row) {
        return (0.0, 0.0);
    }
    let coupon = coupon_on(row, price);
    let price = price + change_on(row, price);
    let rest = owed.min(price - deposit).max(0.0);
    (rest, (price - rest - coupon).max(0.0))
}

fn share_on(row: &BookingRow, all: Option<f64>, price: f64, products: f64) -> f64 {
    let off = row.payment.get("datesOff").and_then(Value::as_object).into_iter().flatten().filter_map(|(date, less)| less.as_f64().filter(|less| *less < price_on(row, date).0));
    let (all, total) = (all.unwrap_or(0.0), amount_micros(Some(&row.total)).unwrap_or(0.0) + off.sum::<f64>() - products);
    if total <= 0.0 {
        return 0.0;
    }
    let cent = madops_base::shared::money::minor_unit(str_of(&row.total, "currency").unwrap_or("")) as f64;
    (all * price / total / cent).trunc() * cent
}

fn on_products(row: &BookingRow) -> f64 {
    row.payment.get("productsOff").and_then(Value::as_f64).unwrap_or(0.0)
}

fn coupon_on(row: &BookingRow, price: f64) -> f64 {
    let off = on_products(row);
    let products = row.lines.as_array().into_iter().flatten().filter(|l| off > 0.0 && l["kind"] == "product").filter_map(|l| amount_micros(l.get("amount"))).sum();
    share_on(row, amount_micros(row.payment.get("discount")).map(|all| (all - off).max(0.0)), price, products)
}

fn change_on(row: &BookingRow, price: f64) -> f64 {
    let some_by_visit = by_some_visit(row);
    share_on(row, row.payment.get("restChange").and_then(Value::as_f64).map(|change| if some_by_visit { change } else { change.min(0.0) }), price, 0.0)
}

fn by_some_visit(row: &BookingRow) -> bool {
    visits::paid_by_visit(row, None) || row.payment["visitDates"].as_array().is_some_and(|dates| !dates.is_empty())
}

fn ask_for_what_is_on(next: &mut BookingRow, coupon: f64, change: f64) {
    if coupon != 0.0 {
        let left = amount_micros(next.payment.get("discount")).unwrap_or(0.0) - coupon;
        set(&mut next.payment, "discount", money(left, str_of(&next.total, "currency").unwrap_or("")));
    }
    if change != 0.0 {
        let left = next.payment.get("restChange").and_then(Value::as_f64).unwrap_or(0.0) - change;
        set(&mut next.payment, "restChange", json!(left as i64));
    }
    if unpaid(next) {
        next.payment = asked_now(&next.payment, std::slice::from_ref(next));
    }
}

fn settled(row: &BookingRow) -> bool {
    matches!(str_of(&row.payment, "status"), Some("paid" | "part-paid" | "refunded"))
}

fn owes_what_is_left(row: &mut BookingRow) {
    if settled(row) {
        row.payment = with_due(&row.payment, std::slice::from_ref(row));
    }
}

fn put_aside(payment: &mut Value, more: f64) {
    let all = payment.get("aside").and_then(Value::as_f64).unwrap_or(0.0) + more;
    set(payment, "aside", json!(all as i64));
}

fn gift_known(next: &mut BookingRow, was: &BookingRow) {
    let due = |payment: &Value| amount_micros(payment.get("due")).unwrap_or(0.0);
    let gift = due(&with_due(&was.payment, std::slice::from_ref(was))) - due(&was.payment);
    if settled(was) && gift > 0.0 {
        put_aside(&mut next.payment, -gift);
    }
}

fn held(row: &BookingRow) -> f64 {
    let of = |field: &str| amount_micros(row.payment.get(field)).unwrap_or(0.0);
    of("paid") - of("refunded").max(of("goesBack"))
}

pub fn refunded_of(payment: &Value) -> f64 {
    amount_micros(payment.get("refunded")).unwrap_or(0.0) - amount_micros(payment.get("feeRefunded")).unwrap_or(0.0)
}

async fn went_back(ctx: &Ctx, payment: &Value) -> Result<f64, Error> {
    let of = |v: &Value, field: &str| amount_micros(v.get(field)).unwrap_or(0.0);
    let ids = strings_of(payment.get("paymentIds"));
    let mut gone = 0.0;
    for id in &ids {
        let read = ctx.tools().call("payments.payments.get", json!({ "id": id })).await?.answered_or(&[ErrorCode::Forbidden, ErrorCode::NotFound])?;
        let Some(p) = read else { return Ok(of(payment, "refunded").max(left_of(ctx, &ids).await?.map_or(0.0, |left| of(payment, "paid") - left))) };
        gone += if p["dispute"]["lost"] == true { of(&p, "amount") - of(&p, "fee") - of(&p, "refundable") } else { refunded_of(&p) };
    }
    Ok(gone)
}

async fn give_part_back(ctx: &Ctx, row: &BookingRow, cal: &Value, payment: &mut Value, back: f64, hours: Option<f64>, dates: bool, ask: bool) -> Result<(), Error> {
    let currency = str_of(&row.total, "currency").unwrap_or("").to_owned();
    goes_back(payment, back, &currency);
    let left = if ask { back } else { refund_some(ctx, payment, back, if dates { "The appointment was cancelled." } else { "Places were given back." }, hours.is_none()).await? };
    if left <= 0.0 {
        return Ok(());
    }
    let of = |field: &str| amount_micros(payment.get(field)).unwrap_or(0.0);
    let gone = went_back(ctx, payment).await?;
    let left = (of("goesBack") - gone).max(left).min(of("paid") - gone);
    if left > 0.0 {
        let from = holds_it_all(ctx, payment, left).await?;
        refund_due(ctx, row, cal, &RefundDueCause::Part(hours, money(left, &currency), from, dates));
    }
    Ok(())
}

#[derive(Default)]
struct Off {
    prices: Vec<(String, f64)>,
    coupons: Vec<(String, f64)>,
    change: f64,
    kept: f64,
    back: f64,
    hours: Option<f64>,
    whole: bool,
}

fn taken_off(cal: &Value, row: &BookingRow, gone: &[OccurrenceRead], whole_class: bool, refund: bool, now: i64) -> Result<Off, Error> {
    let mut off = Off::default();
    let mut owed = amount_micros(row.payment.get("due")).unwrap_or(0.0);
    let mut past_rule = false;
    let held = held(row);
    let all_back = held <= 0.0 && amount_micros(row.payment.get("paid")).unwrap_or(0.0) > 0.0;
    for o in gone {
        let date = o.original_date.clone().unwrap_or_default();
        let (price, deposit) = price_on(row, &date);
        let (rest, paid) = part_of(row, owed, price, deposit);
        owed -= rest;
        let hours = refund_hours(cal, row, Some(&date), o.start, whole_class, now).filter(|_| whole_class || paid_late(row, Some(&date), o.start).is_empty());
        let less = if hours.is_none() && !refund && paid > 0.0 && !all_back {
            off.kept += paid;
            if by_some_visit(row) {
                off.change += (rest - price).max(0.0);
            }
            rest
        } else {
            off.hours = off.hours.or(hours);
            past_rule |= hours.is_none() && paid > 0.0;
            off.back += paid;
            off.coupons.push((date.clone(), coupon_on(row, price)));
            off.change += change_on(row, price);
            price
        };
        if price > 0.0 {
            off.prices.push((date, less));
        }
    }
    let less: f64 = off.prices.iter().map(|(_, less)| less).sum();
    let priced: f64 = row.lines.as_array().into_iter().flatten().filter(|l| !l["each"].is_null()).filter_map(|l| amount_micros(l.get("amount"))).sum();
    off.hours = off.hours.filter(|_| !past_rule);
    off.whole = was_paid(row) && !all_back && off.kept <= 0.0 && less >= priced && live_dates(row)?.iter().all(|o| gone.iter().any(|g| g.original_date == o.original_date));
    off.back = if off.whole { held } else { off.back.min(held) };
    Ok(off)
}

pub fn money_of_dates(cal: &Value, row: &BookingRow, dates: &[OccurrenceRead], whole_class: bool, now: i64) -> Result<Option<PaidSoFar>, Error> {
    if !priced_by_date(row) {
        return Ok(None);
    }
    let Off { back, whole, .. } = taken_off(cal, row, dates, whole_class, false, now)?;
    let kept = taken_off(cal, row, dates, whole_class, true, now)?.back;
    let currency = str_of(&row.total, "currency").unwrap_or("").to_owned();
    let deposit = str_of(&row.payment, "status") == Some("part-paid") && row.payment.get("depositEach").is_some();
    let stays = live_dates(row)?.iter().any(|o| !dates.iter().any(|d| d.original_date == o.original_date));
    let extra = row.payment.get("restChange").and_then(Value::as_f64).filter(|_| stays && !by_some_visit(row)).unwrap_or(0.0).max(0.0);
    Ok((kept > 0.0).then_some(PaidSoFar { kept, back, promised: 0.0, whole, currency, deposit, refundable: true, of_a_place: Value::Null, extra, stays: Vec::new(), payment_ids: Vec::new() }))
}

fn reprice(row: &mut BookingRow, date: &str, more: f64) {
    let by_visit = visits::paid_by_visit(row, Some(date));
    let mut left = more.abs();
    for line in row.lines.as_array_mut().into_iter().flatten().filter(|l| counts_on(l, by_visit)) {
        let part = left.min(amount_micros(line.get("each")).unwrap_or(0.0));
        left -= part;
        line["amount"] = money(amount_micros(line.get("amount")).unwrap_or(0.0) + part * more.signum(), str_of(&line["amount"], "currency").unwrap_or(""));
    }
}

pub async fn money_follows(ctx: &Ctx, cal: &Value, was: &BookingRow, next: &mut BookingRow, whole_class: bool, refund: bool, undoing: bool) -> Result<(), Error> {
    let over = next.status == "cancelled";
    let settled = settled(was);
    if !priced_by_date(was) || (over && !settled) {
        return Ok(());
    }
    let (had, on) = (live_dates(was)?, live_dates(next)?);
    let mut gone = had.clone();
    gone.retain(|o| !on.iter().any(|n| n.original_date == o.original_date) && (!over || o.end > ctx.now()));
    let off = taken_off(cal, was, &gone, whole_class, refund, ctx.now())?;
    if over && off.whole {
        next.payment = refund_if_due(ctx, db_of(ctx)?, &place_of(&ctx.tenant)?, was, whole_class || off.hours.is_some(), refund).await?.0;
        return Ok(());
    }
    let mut taken = next.payment.get("datesOff").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut coupons = next.payment.get("couponOff").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut coupon = 0.0;
    for date in on.iter().filter(|n| !had.iter().any(|o| o.original_date == n.original_date)).filter_map(|n| n.original_date.as_deref()) {
        let Some(price) = taken.shift_remove(date).and_then(|p| p.as_f64()) else { continue };
        if undoing && settled && price >= price_on(next, date).0 {
            return Err(invalid("entryId", "It cannot come back: what was paid for it goes back to them. Book it again.").into());
        }
        reprice(next, date, price);
        coupon -= coupons.shift_remove(date).and_then(|part| part.as_f64()).unwrap_or(0.0);
    }
    for (date, less) in off.prices {
        reprice(next, &date, -less);
        taken.insert(date, json!(less));
    }
    if !taken.is_empty() || next.payment.get("datesOff").is_some() {
        set(&mut next.payment, "datesOff", Value::Object(taken));
    }
    if next.lines == was.lines {
        return Ok(());
    }
    next.total = total_of(next.lines.as_array().map_or(&[][..], Vec::as_slice))?;
    gift_known(next, was);
    for (date, part) in off.coupons.into_iter().filter(|(_, part)| *part > 0.0) {
        coupon += part;
        coupons.insert(date, json!(part));
    }
    ask_for_what_is_on(next, coupon, off.change);
    if !coupons.is_empty() || next.payment.get("couponOff").is_some() {
        set(&mut next.payment, "couponOff", Value::Object(coupons));
    }
    if next.payment.get("restInvoiceId").is_some_and(madops_base::js::truthy) {
        set(&mut next.payment, "restFailedAt", Value::Null);
    }
    if unpaid(was) {
        close_checkout(ctx, &was.id, CLOSE_CHECKOUT).await?;
    }
    if off.back > 0.0 {
        give_part_back(ctx, was, cal, &mut next.payment, off.back, off.hours, true, undoing || self_service(ctx)).await?;
    }
    owes_what_is_left(next);
    Ok(())
}

pub fn keep_only_paid(row: &mut BookingRow) -> Result<(), Error> {
    let Some(mut taken) = row.payment.get("datesOff").and_then(Value::as_object).filter(|_| row.status != "cancelled").cloned() else { return Ok(()) };
    let was = row.clone();
    let on = live_dates(row)?;
    for (date, off) in taken.iter_mut().filter(|(date, _)| !on.iter().any(|o| o.original_date.as_ref() == Some(*date))) {
        let (price, deposit) = price_on(row, date);
        let less = if unpaid(row) { price } else { price - deposit };
        let had = off.as_f64().unwrap_or(0.0);
        if less > had && (unpaid(row) || had == 0.0) {
            reprice(row, date, had);
            reprice(row, date, -less);
            *off = json!(less);
            if less >= price {
                ask_for_what_is_on(row, coupon_on(&was, price), change_on(&was, price));
            }
        }
    }
    if row.lines != was.lines {
        row.total = total_of(row.lines.as_array().map_or(&[][..], Vec::as_slice))?;
        set(&mut row.payment, "datesOff", Value::Object(taken));
        if row.payment.get("restInvoiceId").is_some_and(madops_base::js::truthy) {
            set(&mut row.payment, "restFailedAt", Value::Null);
        }
    }
    Ok(())
}

fn hours_for_a_place(cal: &Value, row: &BookingRow, now: i64) -> Option<f64> {
    refund_hours(cal, row, None, row.start_at, false, now).filter(|_| stays_of(row).is_empty())
}

pub fn money_of_a_place(cal: &Value, row: &BookingRow, now: i64) -> Value {
    if row.seats < 2 || row.status == "cancelled" {
        return Value::Null;
    }
    let back = keep_paying(row, row.seats - 1).1.min(held(row));
    if back <= 0.0 { Value::Null } else { json!({ "amount": money(back, str_of(&row.total, "currency").unwrap_or("")), "refunded": hours_for_a_place(cal, row, now).is_some() }) }
}

pub fn goes_back(payment: &mut Value, more: f64, currency: &str) -> f64 {
    let of = |field: &str| amount_micros(payment.get(field)).unwrap_or(0.0);
    let gone = of("refunded");
    let gift = (gone - of("goesBack")).max(0.0);
    let all = of("goesBack") + gift + more;
    if gift > 0.0 {
        put_aside(payment, -gift);
    }
    set(payment, "goesBack", money(all, currency));
    all - gone
}

pub async fn holds_it_all(ctx: &Ctx, payment: &Value, amount: f64) -> Result<Option<String>, Error> {
    let ids = strings_of(payment.get("paymentIds"));
    if let [only] = ids.as_slice() {
        return Ok(Some(only.clone()).filter(|only| payment["byHand"]["paymentId"] != **only));
    }
    for id in ids.into_iter().rev() {
        let read = ctx.tools().call("payments.payments.get", json!({ "id": id })).await?.answered_or(&[ErrorCode::Forbidden, ErrorCode::NotFound])?;
        if read.as_ref().is_some_and(|p| p["byHand"] != true && amount_micros(p.get("refundable")).is_some_and(|holds| holds >= amount)) {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

async fn refund_some(ctx: &Ctx, payment: &Value, amount: f64, reason: &str, asked_only: bool) -> Result<f64, Error> {
    let mut left = amount;
    let all = amount_micros(payment.get("goesBack")).unwrap_or(0.0);
    for payment_id in strings_of(payment.get("paymentIds")).iter().rev() {
        let now = ctx.tools().call("payments.payments.get", json!({ "id": payment_id })).await?.into_result().map_err(pass_on)?;
        let some = amount_micros(now.get("refundable")).unwrap_or(0.0).min(left);
        if some <= 0.0 || now["byHand"] == true {
            continue;
        }
        let asked = json!({ "paymentId": payment_id, "amount": money(some, str_of(&now["amount"], "currency").unwrap_or("")), "reason": reason });
        let key = NestedCallOptions { key: Some(format!("refund-{payment_id}-{all}")), ..Default::default() };
        match ctx.tools().call_with("payments.refunds.create", asked, key).await?.into_result() {
            Ok(_) => left -= some,
            Err(error) if stops_refund(&error, asked_only && left == amount) => return Err(pass_on(error)),
            Err(_) => {}
        }
    }
    Ok(left)
}

#[allow(clippy::too_many_arguments)]
async fn keep_places(ctx: &Ctx, db: &Db, place: &Place, view: &BookingView, before: Versioned, keep: i64, proven_by: Option<&'static str>, refund: bool, quiet: bool) -> Result<Value, Error> {
    let row = before.row.clone();
    let now = ctx.now();
    if keep == row.seats {
        return Ok(kept(ctx, answer_of(ctx, db, place, view, &row, &row.id).await?));
    }
    let named = row.guests.as_array().map_or(0, Vec::len) as i64;
    let refusal = match row.status.as_str() {
        "cancelled" => Some("This appointment is cancelled.".to_owned()),
        "held" => Some("It is not paid yet: cancel it, or let the unpaid hold lapse, and book the places wanted.".to_owned()),
        "showed" | "no-show" => Some("This appointment is over.".to_owned()),
        _ if keep > row.seats => Some(format!("It has {} places. Book more places on their own.", row.seats)),
        _ if keep <= named => Some(format!("{named} guests are named on it, so it keeps at least {} places.", named + 1)),
        _ if row.payment.get("restInvoiceId").is_some_and(|id| !id.is_null()) => Some("The rest of it is on an invoice already, so its places stay as they are.".to_owned()),
        _ => None,
    };
    if let Some(why) = refusal {
        return Err(invalid("keepSeats", why).into());
    }
    let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let gone = row.seats - keep;
    let (mut next, back) = keep_paying(&row, keep);
    if str_of(&row.payment, "status") == Some("pending") {
        close_checkout(ctx, &row.id, CLOSE_CHECKOUT).await?;
        set(&mut next.payment, "checkout", Value::Null);
    }
    let hours = hours_for_a_place(&cal.data, &row, now);
    let held = held(&row);
    if back > 0.0 && held > 0.0 {
        if hours.is_some() || refund {
            give_part_back(ctx, &row, &cal.data, &mut next.payment, back.min(held), hours, false, self_service(ctx)).await?;
        } else {
            put_aside(&mut next.payment, back.min(amount_micros(row.payment.get("depositEach")).unwrap_or(0.0) * gone as f64));
        }
    }
    owes_what_is_left(&mut next);
    let visits_back = visits::give_back(ctx, &cal, &row, gone).await?;
    let mut notice = json!({ "kind": "fewer", "places": gone, "items": [{ "date": null, "start": iso_ms(row.start_at), "previousStart": iso_ms(row.start_at) }] });
    if visits_back > 0 {
        set(&mut notice, "visitsBack", json!(visits_back));
    }
    next.notices = Value::Array(with_notices(&row.notices, hushed(vec![notice], quiet, "fewer", row.start_at), now));
    let saved = update_booking(db, place, &next, now).await?;
    log_booking(ctx, Some(&before), &saved)?;
    let mut data = json!({ "bookingId": row.id, "calendarId": row.calendar_id, "contactId": row.contact_id, "start": iso_ms(row.start_at), "seats": keep });
    if quiet {
        set(&mut data, "tellContact", json!(false));
    }
    if let Some(p) = proven_by {
        set(&mut data, "provenBy", json!(p));
    }
    if let Some(told) = told_staff(&cal.data, &row.user_ids) {
        let title = format!("Places given back: {}", cal.str("name").unwrap_or(""));
        let words = |zone: &str, clock: Clock| format!("{gone} given back, {keep} kept, {}", spoken_clock(row.start_at, zone, true, clock));
        let mut notify = notify_of(ctx, &cal.data, &row.time_zone, &told, title, words, &row.id).await?;
        set(&mut notify, "places", json!(gone));
        set(&mut data, "notify", notify);
    }
    raise(ctx, "calendars.booking.places-given-back", &row.id, data);
    answer_of(ctx, db, place, view, &saved.row, &row.id).await
}

async fn rule_for(db: &Db, place: &Place, row: &BookingRow, visit: Option<&[BookingRow]>, on: Option<&OccurrenceRead>, alone: bool, now: i64) -> Result<Option<(PaidSoFar, bool)>, Error> {
    let whole = money_if_cancelled(db, place, row, visit, now).await?;
    let Some(on) = on.filter(|on| alone || !starts_series(on)) else { return Ok(whole.map(|paid| (paid, true))) };
    if !priced_by_date(row) {
        return Ok(whole.map(|paid| (paid, false)));
    }
    let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let (this, from_here) = money_from_date(&cal.data, row, whole.as_ref(), on, now)?;
    Ok(if alone { this } else { from_here }.map(|paid| (paid, true)))
}

async fn with_money(ctx: &Ctx, db: &Db, place: &Place, row: &BookingRow, rule: Option<(PaidSoFar, bool)>, mut answer: Value) -> Result<Value, Error> {
    let Some((paid, known)) = rule else { return Ok(answer) };
    let payer = load_booking(db, place, row.visit_id.as_deref().unwrap_or(&row.id)).await?;
    let payment = &payer.as_ref().unwrap_or(row).payment;
    let of = |field: &str| amount_micros(payment.get(field)).unwrap_or(0.0);
    let goes = if known && paid.back <= 0.0 && of("goesBack") <= of("refunded") && left_of(ctx, &strings_of(payment.get("paymentIds"))).await?.is_some_and(|left| left >= of("paid") - of("refunded")) {
        "kept"
    } else {
        "team"
    };
    set(&mut answer, "wasPaid", json!({ "amount": money(paid.kept, &paid.currency), "deposit": paid.deposit, "goes": goes }));
    Ok(answer)
}

pub async fn cancel_booking(input: Value, ctx: &Ctx, class: Option<usize>) -> Result<Value, Error> {
    let view = &crate::tools::common::booking_view(ctx).await?;
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let place = &place;
    let id = str_of(&input, "id").unwrap_or("").to_owned();
    let occurrence_date = str_of(&input, "occurrenceDate");
    let reason = str_of(&input, "reason");
    take_under_contact(db, place, &id, true).await?;
    let found = if is_visitor(ctx) { token_booking(db, place, &id, str_of(&input, "token"), true).await? } else { visible_booking(ctx, db, place, &id, true).await? };
    if moved_since(ctx, db, place, &found.row, &input).await? {
        return Err(invalid("shownStart", "This appointment was moved since its page was opened. Look at its new time first.").into());
    }
    if let Some(shown) = amount_micros(input.get("shownRefund")).filter(|_| is_visitor(ctx))
        && crate::tools::manage::back_on_page(ctx, &input).await?.is_some_and(|back| back < shown)
    {
        return Err(invalid("shownRefund", "Less goes back now than its page showed. Look at it again first.").into());
    }
    let (visit, scope) = meant(ctx, db, place, &found.row, occurrence_date, str_of(&input, "scope")).await?;
    let on = if scope == "all" { None } else { occurrence_date };
    if visit.is_none() && !(visits::paid_by_visit(&found.row, on) && change_start(&found.row, on, ctx.now())? > ctx.now()) {
        within_self_service(ctx, db, place, &found.row, ctx.now(), "cancelled", on).await?;
    }
    let before = found;
    let row = before.row.clone();
    let proven_by = if ctx.tenant.principal.kind == PrincipalKind::LiveAiAgent && (row.status != "cancelled" || visit.is_some()) {
        require_verified(ctx, Some(&row.contact_id), row.made_by_agent.as_deref(), Some(row.created_at), str_of(&input, "code"), json!({ "tool": "calendars.bookings.cancel", "input": asked_of(&input) })).await?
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
    let refund = input.get("refund") == Some(&Value::Bool(true));
    if refund {
        let why = if open_slots_only(ctx) {
            Some("Only the business's own people give money back past the Calendar's refund rule.")
        } else if scope != "all" && !priced_by_date(&row) && !(scope == "following" && named.as_ref().is_some_and(starts_series)) {
            Some("This cancels only some dates of a series, whose payment is for all of them. Leave refund out, and refund a part of the payment in Payments.")
        } else if row.status == "cancelled" && was_paid(&row) {
            Some("It is cancelled already. Refund its payment in Payments.")
        } else {
            None
        };
        if let Some(why) = why {
            return Err(invalid("refund", why).into());
        }
        require_right(ctx, place, "payments", RoleAction::Refund, "giving back what was paid for it").await?;
    }
    let agent = ctx.tenant.principal.kind == PrincipalKind::LiveAiAgent && row.status != "cancelled";
    let rule = if agent { rule_for(db, place, &row, visit.as_deref(), named.as_ref().filter(|_| scope != "all"), scope == "this", ctx.now()).await? } else { None };
    if let Some(keep) = input.get("keepSeats").and_then(Value::as_i64) {
        if visit.is_some() || row.recurrence.is_some() {
            return Err(invalid("keepSeats", "Only an appointment on its own gives back some of its places.").into());
        }
        return keep_places(ctx, db, place, view, before, keep, proven_by, refund, untold(ctx, &input)).await;
    }
    if let Some(visit) = &visit {
        let answer = cancel_visit(ctx, db, place, view, &row, visit, reason, proven_by, class.is_some(), refund, untold(ctx, &input)).await?;
        return with_money(ctx, db, place, &row, rule, answer).await;
    }
    if row.status == "cancelled" || (scope == "this" && named.as_ref().is_some_and(|n| n.cancelled)) {
        return Ok(kept(ctx, answer_of(ctx, db, place, view, &row, &row.id).await?));
    }
    let mut next: BookingRow;
    let gone: Vec<OccurrenceRead>;
    match (&named, &row.recurrence) {
        (Some(named), _) if scope == "this" => {
            let exceptions = with_entry(&row.exceptions_raw, named.original_date.as_deref().unwrap_or(""), &Entry { status: Some(None), ..Entry::placed("cancelled") }, ctx.now());
            gone = vec![named.clone()];
            next = row.clone();
            next.set_exceptions(exceptions);
            next.reminders = Value::Array(remove_reminders(&row.reminder_list(), Some(&[named.start]), "The occurrence was cancelled."));
        }
        (Some(named), Some(_)) if scope == "following" && !starts_series(named) => {
            let from = named.original_date.clone().unwrap_or_default();
            gone = occurrences_read(&row.occurrence_source(), None)?.into_iter().filter(|o| o.original_date.clone().unwrap_or_default() >= from && !o.cancelled).collect();
            if gone.is_empty() {
                return Ok(kept(ctx, answer_of(ctx, db, place, view, &row, &row.id).await?));
            }
            next = series_cut_before(&row, &row.recurrence_raw, &from)?;
            let starts: Vec<i64> = gone.iter().map(|o| o.start).collect();
            next.reminders = Value::Array(remove_reminders(&row.reminder_list(), Some(&starts), "The occurrence was cancelled."));
        }
        _ => {
            gone = occurrences_read(&row.occurrence_source(), None)?.into_iter().filter(|o| !o.cancelled && (row.recurrence.is_none() || o.end > ctx.now())).collect();
            if unpaid(&row) {
                close_checkout(ctx, row.visit_id.as_deref().unwrap_or(&row.id), CLOSE_CHECKOUT).await?;
            }
            next = row.clone();
            next.status = "cancelled".into();
            next.cancelled_at = Some(ctx.now());
            next.hold_expires_at = None;
            next.reminders = Value::Array(remove_reminders(&row.reminder_list(), None, "The booking was cancelled."));
            if !priced_by_date(&row) {
                next.payment = cancel_payments(ctx, db, place, std::slice::from_ref(&row), class.is_some(), refund).await?.remove(&row.id).unwrap_or_else(|| row.payment.clone());
            }
        }
    }
    let visits_back = visits::follow(ctx, &row, &next, class.is_some()).await?;
    let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    money_follows(ctx, &cal.data, &row, &mut next, class.is_some(), refund, false).await?;
    let whole = row.recurrence.is_some() && next.status == "cancelled";
    let items = gone.iter().map(|o| item(&o.original_date, None, Some(o.start))).collect();
    let more = [("whole", whole.then(|| json!(true))), ("class", class.map(|people| json!(people))), ("visitsBack", (visits_back > 0).then(|| json!(visits_back)))];
    let notice = change_notice(&cal.data, "cancelled", items, &more);
    let quiet = untold(ctx, &input) || row.status == "held";
    let notice = hushed(notice, quiet, "cancelled", row.start_at);
    let mut saved = keep_change(ctx, db, place, &before, next, notice).await?;
    let told: Vec<(Option<String>, i64)> = if saved.row.status == "cancelled" { vec![(None, gone.iter().map(|o| o.start).min().unwrap_or(row.start_at))] } else { gone.iter().map(|o| (o.original_date.clone(), o.start)).collect() };
    for (i, (date, start)) in told.iter().enumerate() {
        cancelled_event(ctx, &row, &cal.data, date.as_deref(), *start, reason, proven_by, if i == 0 && class.is_none() { gone.len().max(1) } else { 0 }, quiet).await?;
    }
    if let Some(visit_id) = &row.visit_id
        && let Some(payer) = keep_visit_due(ctx, db, place, visit_id).await?.filter(|p| p.id == row.id)
    {
        saved.row = payer;
    }
    let answer = answer_of(ctx, db, place, view, &saved.row, &row.id).await?;
    with_money(ctx, db, place, &row, rule, answer).await
}

async fn still_bookable(ctx: &Ctx, db: &Db, place: &Place, row: &BookingRow, booked: &[Occurrence]) -> Result<(), Error> {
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
            return Err(invalid("status", "That time is taken now, so it cannot be booked; book another time.").into());
        }
        refuse_double_booking(ctx, db, place, &cal.id, (&row.contact_id, row.booked_for.as_deref()), booked, std::slice::from_ref(&row.id), "status", None).await?;
    }
    Ok(())
}

async fn still_there(ctx: &Ctx, db: &Db, place: &Place, row: &BookingRow, next: &BookingRow) -> Result<(), Error> {
    let now = ctx.now();
    let had = held_times(&source_of_row(row), None)?;
    let mut back = held_times(&source_of_row(next), None)?;
    back.retain(|o| o.end > now && !had.contains(o));
    if back.is_empty() {
        return Ok(());
    }
    for o in &mut back {
        o.start = o.start.max(now);
    }
    let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    lock_keys(db, &std::iter::once(&cal.id).chain(&next.user_ids).chain(&next.resource_ids).cloned().collect::<Vec<_>>()).await?;
    let team = Team { user_ids: next.user_ids.clone(), resource_ids: next.resource_ids.clone() };
    let from = back.iter().map(|o| o.start).min().unwrap_or(now);
    let to = back.iter().map(|o| o.end).max().unwrap_or(now);
    let setting = by_hand_for(ctx, &setting_of(ctx, db, place, &cal.id, &also_booking(&cal.data, &team), from, to, now, std::slice::from_ref(&row.id)).await?);
    if back.iter().any(|o| !fits(&setting, &team, o.start, o.end, row.seats, FitOptions { skip_rules: true, ..Default::default() }).ok) {
        return Err(invalid("status", "This time is taken now. Give the appointment someone or something that is free first, or move it.").into());
    }
    refuse_double_booking(ctx, db, place, &cal.id, (&next.contact_id, next.booked_for.as_deref()), &back, std::slice::from_ref(&row.id), "status", None).await
}

fn source_of_row(row: &BookingRow) -> SeriesSource<'_> {
    SeriesSource { start_at: row.start_at, end_at: row.end_at, recurrence: row.recurrence.as_ref(), exceptions: &row.exceptions }
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut view = crate::tools::common::booking_view(&ctx).await?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let place = &place;
    let ctx = &ctx;
    let id = str_of(&input, "id").unwrap_or("").to_owned();
    let linking = str_of(&input, "opportunityId").map(str::to_owned);
    let to = str_of(&input, "contactId").map(str::to_owned);
    if to.is_some() {
        take_with(db, place, &id, true, &to.iter().chain(&linking).cloned().collect::<Vec<_>>()).await?;
    }
    let partner_first = match &linking {
        Some(o) => opportunity_locked_first(db, place, &id, o).await?,
        None => false,
    };
    if let (Some(o), true) = (&linking, partner_first) {
        lock_records(db, place, std::slice::from_ref(o)).await?;
    }
    if input.get("status").is_some() {
        lock_visit(db, place, &id).await?;
    }
    let mut before = visible_booking(ctx, db, place, &id, true).await?;
    if let (Some(o), false) = (&linking, partner_first) {
        lock_records(db, place, std::slice::from_ref(o)).await?;
    }
    let to = to.filter(|to| *to != before.row.contact_id);
    if let Some(to) = &to {
        if input.get("occurrenceDate").is_some() {
            return Err(invalid("contactId", "A series goes to someone else whole: leave out occurrenceDate.").into());
        }
        before = give_to_contact(ctx, db, place, before, to).await?;
    }
    view.mine = booked_contacts(ctx, db, place, std::slice::from_ref(&before.row)).await?.into_keys().collect();
    update_taken(ctx, db, place, &view, before, &input, to.is_some()).await
}

pub async fn confirm_for_contact(ctx: &Ctx, db: &Db, place: &Place, id: &str, occurrence_date: Option<&str>) -> Result<(), Error> {
    let view = &crate::tools::common::booking_view(ctx).await?;
    take_under_contact(db, place, id, true).await?;
    let Some(row) = load_booking(db, place, id).await? else { return Err(not_found().into()) };
    let all = visit_rows(db, place, &row).await?.unwrap_or_else(|| vec![row]);
    let versions = lock_records(db, place, &all.iter().map(|r| r.id.clone()).collect::<Vec<_>>()).await?;
    let open = |r: &BookingRow| match occurrence_date.filter(|_| r.recurrence.is_some()) {
        Some(date) => named_occurrence(r, date).is_ok_and(|o| o.status == "booked"),
        None => r.recurrence.is_some() || r.status == "booked",
    };
    for row in all.into_iter().filter(open) {
        let mut input = json!({ "status": "confirmed", "by": BY_CONTACT });
        if let Some(date) = occurrence_date.filter(|_| row.recurrence.is_some()) {
            input["occurrenceDate"] = json!(date);
        }
        let version = versions.get(&row.id).copied().unwrap_or(1);
        update_taken(ctx, db, place, view, Versioned { row, version }, &input, false).await?;
    }
    Ok(())
}

async fn confirm(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let id = str_of(&input, "id").unwrap_or("");
    take_under_contact(db, &place, id, true).await?;
    let found = token_booking(db, &place, id, str_of(&input, "token"), false).await?;
    let date = str_of(&input, "occurrenceDate");
    let refused = || -> Error { invalid("id", "This appointment can no longer be confirmed.").into() };
    let (start, cancelled) = match date {
        None => (found.row.start_at, false),
        Some(date) => named_occurrence(&found.row, date).map(|o| (o.start, o.status == "cancelled"))?,
    };
    if found.row.status == "cancelled" || cancelled || start <= ctx.now() {
        return Err(refused());
    }
    if moved_since(&ctx, db, &place, &found.row, &input).await? {
        return Ok(kept(&ctx, json!({ "confirmed": false })));
    }
    confirm_for_contact(&ctx, db, &place, id, date).await?;
    let done = json!({ "confirmed": true });
    if ctx.activity.recorded() {
        return Ok(done);
    }
    let Some(row) = load_booking(db, &place, id).await? else { return Err(not_found().into()) };
    let status = match date {
        None => row.status,
        Some(date) => named_occurrence(&row, date)?.status,
    };
    if status == "confirmed" { Ok(kept(&ctx, done)) } else { Err(refused()) }
}

async fn update_taken(ctx: &Ctx, db: &Db, place: &Place, view: &BookingView, before: Versioned, input: &Value, given: bool) -> Result<Value, Error> {
    let row = before.row.clone();
    let mut next = row.clone();
    let named = match str_of(input, "occurrenceDate") {
        None => None,
        Some(date) => Some(named_occurrence(&row, date)?),
    };
    let answer = |out: &BookingRow, note_ids: &[String]| -> Result<Value, Error> {
        let whole = booking_out_at(view, out, note_ids);
        let occurrence = match &named {
            None => None,
            Some(n) => occurrence_of(&out.occurrence_source(), n.original_date.as_deref())?,
        };
        Ok(match occurrence {
            None => whole,
            Some(o) => occurrence_out(&whole, &o),
        })
    };
    let scope = str_of(input, "scope").unwrap_or(if named.is_none() { "all" } else { "this" });
    if row.recurrence.is_some() && scope != "all" && named.is_none() {
        return Err(invalid("occurrenceDate", "Name the occurrence the change starts at with occurrenceDate, or use the scope \"all\" for the whole series.").into());
    }
    let mut confirm_held = false;
    let asked_status = str_of(input, "status");
    if let Some(asked) = asked_status {
        let custom: Vec<String> = list_objects(db, place, kinds::STATUS, Some(false), None).await?.iter().map(|s| s.str("name").unwrap_or("").to_owned()).collect();
        let mut allowed: Vec<String> = SETTABLE_STATUSES.iter().map(|s| (*s).to_owned()).collect();
        allowed.extend(custom);
        let Some(status) = allowed.iter().find(|s| to_lower(s) == to_lower(asked)).cloned() else {
            return Err(invalid("status", format!("\"{asked}\" is not a status here. Use one of: {}.", allowed.join(", "))).into());
        };
        if row.status == "cancelled" {
            return Err(invalid("status", "This appointment is cancelled and stays cancelled: book a new one.").into());
        }
        let series_statuses = SERIES_STATUSES.join(" or ");
        let frees = status == "no-show" && get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?.data.get("seats").and_then(Value::as_f64).unwrap_or(1.0) <= 1.0;
        if row.recurrence.is_none() || scope == "all" {
            if row.recurrence.is_some() && !SERIES_STATUSES.contains(&status.as_str()) {
                return Err(invalid("status", format!("A series takes \"{status}\" one appointment at a time: name the occurrence with occurrenceDate. The whole series takes {series_statuses}.")).into());
            }
            next.status = status.clone();
            if row.recurrence.is_none() {
                let own = (status == "no-show").then(|| status.clone());
                next.set_exceptions(with_entry(&next.exceptions_raw, "", &Entry { status: Some(own), frees, ..Default::default() }, ctx.now()));
            } else {
                for e in &row.exceptions {
                    if e.status.as_deref().is_some_and(|s| SERIES_STATUSES.contains(&s)) {
                        let exceptions = with_entry(&next.exceptions_raw, &e.original_date, &Entry { status: Some(None), ..Default::default() }, ctx.now());
                        next.set_exceptions(exceptions);
                    }
                }
            }
            if row.status == "held" {
                let held: Vec<Occurrence> = occurrences_of(&source_of_row(&row), None)?.into_iter().filter(|o| o.state != "cancelled").collect();
                still_bookable(ctx, db, place, &row, &held).await?;
                next.hold_expires_at = None;
                next.reminders = Value::Array(drop_passed(&row.reminder_list(), ctx.now(), "Dropped: its time had passed when the appointment was booked."));
                confirm_held = true;
            }
        } else if let Some(named) = &named {
            if row.status == "held" {
                return Err(invalid("id", "This series is held until it is paid, so its occurrences have no status of their own yet.").into());
            }
            let on = named.original_date.clone().unwrap_or_default();
            if named.cancelled && scope == "this" {
                return Err(invalid("occurrenceDate", format!("The occurrence on {on} is cancelled and stays cancelled: book a new appointment.")).into());
            }
            let targets: Vec<OccurrenceRead> = if scope == "following" {
                if !SERIES_STATUSES.contains(&status.as_str()) {
                    return Err(invalid("status", format!("This and every later occurrence take {series_statuses} only: set \"{status}\" on one occurrence at a time.")).into());
                }
                occurrences_read(&row.occurrence_source(), None)?.into_iter().filter(|o| o.index >= named.index && SERIES_STATUSES.contains(&o.status.as_str())).collect()
            } else {
                if OUTCOME_STATUSES.contains(&status.as_str()) && named.start > ctx.now() {
                    return Err(invalid("status", format!("The occurrence on {on} has not started yet, so it cannot be marked {status}.")).into());
                }
                vec![named.clone()]
            };
            for o in &targets {
                let own = if status == series_status_at(&row.status, o.index) { None } else { Some(status.clone()) };
                let exceptions = with_entry(&next.exceptions_raw, o.original_date.as_deref().unwrap_or(""), &Entry { status: Some(own), frees, ..Default::default() }, ctx.now());
                next.set_exceptions(exceptions);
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
    if input.get("bookedFor").is_some() {
        next.booked_for = booked_for(db, place, &next.contact_id, input).await?;
    }
    if let Some(address) = str_of(&input, "address") {
        let kind = if str_of(&row.location, "kind") == Some("customer") { "customer" } else { "address" };
        next.location = json!({ "kind": kind, "videoUrl": null, "phone": null, "address": address });
    }
    let mut given_by = None;
    if let Some(users) = input.get("userIds").map(|ids| strings_of(Some(ids))) {
        let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
        if is_class(&cal.data) {
            return Err(invalid("userIds", "This appointment is a place in a class: hand the class over with calendars.classes.hand-over.").into());
        }
        if next.status == "cancelled" {
            return Err(invalid("userIds", "This appointment is cancelled, so nobody takes it.").into());
        }
        for user in users.iter().filter(|id| !row.user_ids.contains(id)) {
            require_staff(db, place, user, "userIds").await?;
        }
        if users.iter().any(|id| !row.user_ids.contains(id)) || users.len() != row.user_ids.len() {
            lock_keys(db, &std::iter::once(cal.id.clone()).chain(users.iter().cloned()).collect::<Vec<_>>()).await?;
            let new: Vec<String> = users.iter().filter(|id| !row.user_ids.contains(id)).cloned().collect();
            let busy = busy_among(ctx, db, place, &cal, &next, alone(&new), std::slice::from_ref(&row.id)).await?;
            if let Some(names) = staff_names(db, &busy).await? {
                return Err(invalid("userIds", format!("{names} is busy then, with another appointment or time blocked off.")).into());
            }
            next.user_ids = users;
            next.notices = Value::Array(with_notices(&next.notices, told_handed(&cal.data, &row, &next, &new, ctx.now())?, ctx.now()));
            given_by = Some(cal);
        }
    }
    if let Some(resources) = input.get("resourceIds").map(|ids| strings_of(Some(ids))).filter(|ids| *ids != row.resource_ids) {
        let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
        if is_class(&cal.data) {
            return Err(invalid("resourceIds", "This appointment is a place in a class, which has one Resource for everyone.").into());
        }
        if next.status == "cancelled" {
            return Err(invalid("resourceIds", "This appointment is cancelled, so it needs no Resource.").into());
        }
        lock_keys(db, &std::iter::once(cal.id.clone()).chain(resources.iter().cloned()).collect::<Vec<_>>()).await?;
        let new: Vec<String> = resources.iter().filter(|id| !row.resource_ids.contains(id)).cloned().collect();
        let mut names = HashMap::new();
        for id in &new {
            let Some(found) = find_object(db, place, kinds::RESOURCE, id, Find::default()).await? else { return Err(invalid("resourceIds", "No such Resource in this Sub-account.").into()) };
            names.insert(id.clone(), found.str("name").unwrap_or("").to_owned());
        }
        let teams = new.into_iter().map(|id| Team { user_ids: Vec::new(), resource_ids: vec![id] }).collect();
        if let Some(id) = busy_among(ctx, db, place, &cal, &next, teams, std::slice::from_ref(&row.id)).await?.first() {
            return Err(invalid("resourceIds", format!("{} is taken then, by another appointment or time blocked off.", names[id])).into());
        }
        next.resource_ids = resources;
    }
    if asked_status.is_some() {
        still_there(ctx, db, place, &row, &next).await?;
    }
    let same = given_by.is_none() && next.resource_ids == row.resource_ids && next.status == row.status && same_value(&next.location, &row.location) && same_value(&next.exceptions_raw, &row.exceptions_raw) && same_value(&next.answers, &row.answers) && next.title == row.title && next.booked_for == row.booked_for;
    let linked = with_opportunities(ctx, db, place, vec![row.clone()]).await?.into_iter().next();
    let asked_opportunity = input.get("opportunityId");
    let opportunity_moves = match asked_opportunity {
        None => false,
        Some(v) => v.as_str() != linked.as_ref().and_then(|l| l.opportunity_id.as_deref()),
    };
    if same && !opportunity_moves {
        let notes = notes_of(db, place, std::slice::from_ref(&row.id)).await?;
        let out = answer(linked.as_ref().unwrap_or(&row), notes_for(&notes, &row.id))?;
        return Ok(if given { out } else { kept(ctx, out) });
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
        hold_booked(ctx, db, place, &saved.row, false).await?;
        plan_confirmation(db, &row.id).await?;
    }
    if next.status != row.status {
        keep_follow_up(db, place, &saved.row, ctx.now()).await?;
    }
    if let Some(cal) = given_by {
        recheck_clashes_elsewhere(ctx, db, place, &timed(&row), ctx.now()).await?;
        given_event(ctx, &cal.data, &row, &saved.row).await?;
    }
    let by = || str_of(input, "by").map(|by| ("by", json!(by)));
    if next.status != row.status {
        status_changed(ctx, &row, &row.status, &next.status, None, saved.row.start_at, by());
    } else {
        let was: Vec<(Option<String>, String)> = occurrences_read(&row.occurrence_source(), None)?.into_iter().map(|o| (o.original_date, o.status)).collect();
        for o in occurrences_read(&saved.row.occurrence_source(), None)? {
            if let Some((_, from)) = was.iter().find(|(d, _)| *d == o.original_date) {
                if *from != o.status {
                    status_changed(ctx, &row, from, &o.status, o.original_date.as_deref(), o.start, by());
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
        let mut named = query_records(db, &env, &ctx.visibility, &QueryOptions { filter: Some(&filter), limit: Some(1000), uncounted: true, ..Default::default() }).await?.ids;
        if let (true, Some(me)) = (ctx.visibility.only_assigned, &ctx.visibility.viewer_id) {
            let booked = rows(db, "SELECT DISTINCT contact_id FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND $3::uuid = ANY (user_ids)", &[text(&place.sub_account_id), text(&place.account_id), text(me)]).await?;
            let any = RecordVisibility { only_assigned: false, ..ctx.visibility.clone() };
            let ids = Some(booked.iter().map(|b| b.string("contact_id")).collect());
            named.extend(query_records(db, &env, &any, &QueryOptions { filter: Some(&filter), ids, limit: Some(1000), uncounted: true, ..Default::default() }).await?.ids);
        }
        Ok(named)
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
    if filter == Some("unpaid") {
        wheres.push("status NOT IN ('cancelled', 'held') AND (payment ->> 'status' IN ('pending', 'part-paid') OR (payment ->> 'status' = 'none' AND (total ->> 'amountMicros')::numeric > 0))".into());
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
        let shared = list_strings(input, SHARED);
        if shared.is_empty() {
            add(&mut wheres, &mut values, "contact_id = $?", text(contact_id));
        } else {
            values.push(text(contact_id));
            values.push(Param::array(&shared));
            let (theirs, deals) = (values.len() - 1, format!("ANY (${}::uuid[])", values.len()));
            wheres.push(format!(
                "(contact_id = ${theirs} OR id = ANY (ARRAY(SELECT CASE WHEN l.from_id = {deals} THEN l.to_id ELSE l.from_id END FROM record_links l
         WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.deleted_at IS NULL AND (l.from_id = {deals} OR l.to_id = {deals}))))"
            ));
        }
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
        in_days(o) && (filter != Some("upcoming") || (!o.cancelled && o.end > now)) && (filter != Some("cancelled") || o.cancelled) && (filter != Some("unpaid") || !o.cancelled) && status.as_ref().is_none_or(|s| to_lower(&o.status) == *s)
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

async fn unseen(ctx: &Ctx, db: &Db, place: &Place, user_ids: &[String], (from, to): (i64, i64), zone: &str) -> Result<Vec<(BookingRow, Vec<Span>)>, Error> {
    let day = |at: i64| local_of(at, zone).date;
    let input = json!({ "view": "day", "from": day(from), "to": day(to - 1), "userIds": user_ids });
    let found = list_rows(db, place, &input, None, "any", zone, None).await?;
    let seen: HashSet<String> = visible_only(ctx, db, place, found.clone()).await?.into_iter().map(|r| r.id).collect();
    let mut out = Vec::new();
    for row in found.into_iter().filter(|r| !seen.contains(&r.id)) {
        let spans = held_times(&source_of_row(&row), Some(Range { from: Some(from), to: Some(to) }))?.into_iter().filter(|_| row.status != "cancelled").map(|o| Span { start: o.start, end: o.end }).collect();
        out.push((row, spans));
    }
    Ok(out)
}

async fn opportunities_with(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str) -> Result<Vec<String>, Error> {
    let env = filter_env(db, place, OPPORTUNITY_KIND, Reader::Context(ctx), FilterEnvOptions::default()).await?;
    let on = json!({ "field": "linked.contact", "op": "is", "value": contact_id });
    Ok(query_records(db, &env, &ctx.visibility, &QueryOptions { filter: Some(&on), limit: Some(100), uncounted: true, ..Default::default() }).await?.ids)
}

const SHARED: &str = "onOpportunities";

async fn list(mut input: Value, mut ctx: Ctx) -> Result<Value, Error> {
    let shared = str_of(&input, "contactId").filter(|_| input.get(SHARED).and_then(Value::as_bool) == Some(true)).map(str::to_owned);
    if let Some(contact_id) = &shared {
        ctx.visibility = seen_about(&ctx, contact_id);
    }
    let mut view = crate::tools::common::booking_view(&ctx).await?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    if let (Some(from), Some(to)) = (str_of(&input, "from"), str_of(&input, "to")) {
        if madops_base::json::js_cmp(to, from) == std::cmp::Ordering::Less {
            return Err(invalid("to", "The range ends before it starts.").into());
        }
    }
    let zone = match str_of(&input, "timeZone") {
        Some(z) => z.to_owned(),
        None => own_zone(&ctx, db, &place).await?,
    };
    if let Some(opportunity_id) = str_of(&input, "opportunityId") {
        let opportunity = visible_record(&ctx, &place, opportunity_id, VisibleOptions { lock: false, trash: false }).await?;
        if opportunity.kind != OPPORTUNITY_KIND {
            return Err(not_found().into());
        }
    }
    let key = input_key("calendars.bookings.list", &input);
    if let Some(contact_id) = &shared {
        input[SHARED] = json!(opportunities_with(&ctx, db, &place, contact_id).await?);
    }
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
    let contacts = booked_contacts(&ctx, db, &place, &page_rows).await?;
    view.mine = contacts.keys().cloned().collect();
    let view = &view;
    let unpaid: Vec<String> = if view.amounts && str_of(&input, "filter") == Some("unpaid") { page_rows.iter().filter_map(|r| r.visit_id.clone()).collect() } else { Vec::new() };
    let mut visits: HashMap<String, Vec<BookingRow>> = HashMap::new();
    if !unpaid.is_empty() {
        let sql = format!("SELECT {BOOKING_COLUMNS} FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND visit_id = ANY($3::uuid[]) ORDER BY start_at, id");
        for row in rows(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), Param::array(&unpaid)]).await?.iter().map(BookingRow::from_row) {
            visits.entry(row.visit_id.clone().unwrap_or_default()).or_default().push(row);
        }
    }
    let visits_due: HashMap<String, Value> = visits
        .iter()
        .filter_map(|(id, visit)| {
            let payer = visit.iter().find(|r| r.id == *id)?;
            let shown = if payer.status == "cancelled" { visit.iter().find(|r| r.status != "cancelled")? } else { payer };
            let status = str_of(&payer.payment, "status");
            if status == Some("none") || (shown.id == payer.id && status != Some("pending")) {
                return None;
            }
            let owes = amount_micros(with_due(&payer.payment, visit).get("due"))?;
            Some((shown.id.clone(), money(owes, str_of(&shown.total, "currency").or_else(|| str_of(&payer.total, "currency"))?)))
        })
        .collect();
    let with_opportunity = with_opportunities(&ctx, db, &place, page_rows).await?;
    let expand = str_of(&input, "expand") == Some("occurrences");
    let bookings: Vec<Value> = items
        .iter()
        .map(|item| {
            let local = local_of(item.at, &zone);
            let row = with_opportunity.iter().rev().find(|r| r.id == item.row.id).unwrap_or(&item.row);
            let whole = with_other_phone(&ctx, view, row, booking_out_at(view, row, notes_for(&notes, &item.row.id)));
            let mut out = match &item.occurrence {
                None => whole,
                Some(o) => occurrence_out(&whole, o),
            };
            set(&mut out, "contact", json!(contacts.get(&item.row.id)));
            set(&mut out, "display", json!({ "timeZone": zone, "start": { "date": local.date, "time": local.time, "offset": local.offset } }));
            if let Some(due) = visits_due.get(&item.row.id) {
                set(&mut out, "visitDue", due.clone());
            }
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
        let taken = |user: &str, start: i64, end: i64| json!({ "userId": user, "start": iso_ms(start), "end": iso_ms(end), "title": null });
        let outside = outside_busy(db, &place, &user_ids, from, to, &[]).await?;
        let mut busy: Vec<Value> = outside.iter().map(|b| taken(b.user_ids.first().map_or("", String::as_str), b.start, b.end)).collect();
        for (row, spans) in unseen(&ctx, db, &place, &user_ids, (from, to), &zone).await? {
            for user in row.user_ids.iter().filter(|id| user_ids.contains(id)) {
                busy.extend(spans.iter().map(|s| taken(user, s.start, s.end)));
            }
        }
        busy
    };
    Ok(json!({ "bookings": bookings, "cursor": cursor, "busy": busy }))
}

const EXPORT_COLUMNS: [(&str, &str); 15] = [
    ("start", "Start"),
    ("end", "End"),
    ("timeZone", "Time zone"),
    ("title", "Appointment"),
    ("contactId", "Contact"),
    ("calendarId", "Calendar"),
    ("userIds", "Team members"),
    ("resourceIds", "Resources"),
    ("status", "Status"),
    ("source", "Source"),
    ("seats", "Seats"),
    ("reschedules", "Times rescheduled"),
    ("createdAt", "Booked on"),
    ("cancelledAt", "Cancelled on"),
    ("id", "Appointment ID"),
];

fn source_words(source: &str) -> &str {
    match source {
        "booking-page" => "Booking page",
        "embed" => "Booking widget on a website",
        "staff" => "Booked by your team",
        "ai-agent" => "AI agent",
        "workflow" => "Workflow",
        "client-portal" => "Client Portal",
        "app" => "Connected app",
        "import" => "Imported",
        other => other,
    }
}

async fn export_names(ctx: &Ctx, db: &Db, place: &Place, found: &[BookingRow]) -> Result<HashMap<String, String>, Error> {
    let ids = |each: fn(&BookingRow) -> Vec<String>| found.iter().flat_map(each).collect::<HashSet<_>>().into_iter().collect::<Vec<_>>();
    let mut names = HashMap::new();
    let contacts = booked_contacts(ctx, db, place, found).await?;
    for (id, contact) in named_records(ctx, place, &ids(|row| vec![row.contact_id.clone()])).await? {
        let booked = found.iter().find_map(|row| contacts.get(&row.id).filter(|_| row.contact_id == id)).map(contact_display_name);
        names.insert(id, contact.name.or(booked).unwrap_or_else(|| "No name".to_owned()));
    }
    for (kind, ids) in [(kinds::CALENDAR, ids(|row| vec![row.calendar_id.clone()])), (kinds::RESOURCE, ids(|row| row.resource_ids.clone()))] {
        for object in list_objects(db, place, kind, None, Some(&ids)).await? {
            names.insert(object.id.clone(), object.data.get("name").and_then(Value::as_str).unwrap_or("").to_owned());
        }
    }
    for user in rows(db, "SELECT id, name FROM users WHERE account_id = $1 AND id = ANY ($2::uuid[])", &[text(&place.account_id), Param::array(&ids(|row| row.user_ids.clone()))]).await? {
        names.insert(user.string("id"), user.string("name"));
    }
    Ok(names)
}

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
    let business = place_zone(db, &place).await?;
    let zone = str_of(&input, "timeZone").unwrap_or(&business);
    let found = visible_only(&ctx, db, &place, list_rows(db, &place, &input, contact_ids.as_deref(), "any", zone, None).await?).await?;
    let hidden = hidden_keys(&load_fields(db, &place, Some(BOOKING_KIND), LoadFields::default()).await?, &ctx.visibility);
    let all: Vec<String> = EXPORT_COLUMNS.iter().filter(|(key, _)| !hidden.contains(*key)).map(|(key, _)| (*key).to_owned()).collect();
    let asked = strings_of(input.get("columns"));
    let columns: Vec<String> = if asked.is_empty() { all.clone() } else { asked };
    for (i, column) in columns.iter().enumerate() {
        if !all.contains(column) {
            return Err(invalid(format!("columns.{i}"), format!("Unknown column {column}. Use: {}.", all.join(", "))).into());
        }
    }
    let mut held = ExportHolds::default();
    held.fields.insert(BOOKING_KIND.to_owned(), HeldKeys::Keys(columns.clone()));
    if columns.iter().any(|c| c == "contactId") {
        held.fields.insert("contact".to_owned(), HeldKeys::Keys(vec!["firstName".to_owned(), "lastName".to_owned()]));
    }
    let holds = holds_json(&held);
    let names = export_names(&ctx, db, &place, &found).await?;
    let said = |ids: &[String], gone: &str| ids.iter().map(|id| names.get(id).filter(|n| !n.is_empty()).map_or(gone, String::as_str)).collect::<Vec<_>>().join("; ");
    let at = |ms: i64| {
        let local = local_of(ms, &business);
        format!("{} {}", local.date, local.time)
    };
    let headings: Vec<String> = columns.iter().filter_map(|key| EXPORT_COLUMNS.iter().find(|(known, _)| known == key)).map(|(_, words)| (*words).to_owned()).collect();
    let csv = csv_file(&headings, &found, |row| {
        let out = booking_out(row, &[]);
        columns
            .iter()
            .map(|key| match key.as_str() {
                "start" => at(row.start_at),
                "end" => at(row.end_at),
                "createdAt" => at(row.created_at),
                "cancelledAt" => row.cancelled_at.map(at).unwrap_or_default(),
                "timeZone" => business.clone(),
                "contactId" => said(std::slice::from_ref(&row.contact_id), "A deleted Contact"),
                "calendarId" => said(std::slice::from_ref(&row.calendar_id), "A deleted Calendar"),
                "userIds" => said(&row.user_ids, "A deleted User"),
                "resourceIds" => said(&row.resource_ids, "A deleted resource"),
                "source" => out["source"].as_str().map(source_words).unwrap_or_default().to_owned(),
                "status" => row.status.chars().take(1).flat_map(char::to_uppercase).chain(row.status.chars().skip(1)).collect(),
                _ => csv_cell(out.get(key).unwrap_or(&Value::Null)),
            })
            .collect()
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

pub async fn whole_visit(db: &Db, place: &Place, visit_id: &str) -> Result<Vec<BookingRow>, Error> {
    let found = rows(
        db,
        &format!("SELECT {BOOKING_COLUMNS} FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND visit_id = $3 ORDER BY start_at, id"),
        &[text(&place.sub_account_id), text(&place.account_id), text(visit_id)],
    )
    .await?;
    Ok(found.iter().map(BookingRow::from_row).collect())
}

fn named<'a>(services: impl Iterator<Item = &'a Obj>) -> String {
    services.filter_map(|cal| cal.str("name")).collect::<Vec<_>>().join(", ").chars().take(300).collect()
}

pub async fn service_names(db: &Db, place: &Place, visit: &[BookingRow]) -> Result<String, Error> {
    let cals = visit_calendars(db, place, visit).await?;
    Ok(named(visit.iter().filter_map(|r| cals.get(&r.calendar_id))))
}

pub fn with_due(payment: &Value, pays_for: &[BookingRow]) -> Value {
    let none_on = pays_for.iter().all(|r| r.status == "cancelled");
    let price: f64 = pays_for.iter().filter(|r| none_on || r.status != "cancelled").filter_map(|r| amount_micros(Some(&r.total))).sum();
    let paid = payment.get("paid");
    let some_on = pays_for.iter().any(|r| r.recurrence.is_none() || by_some_visit(r) || live_dates(r).is_ok_and(|on| !on.is_empty()));
    let changed = payment.get("restChange").and_then(Value::as_f64).map_or(0.0, |change| if some_on { change } else { change.min(0.0) });
    let of = |field: &str| amount_micros(payment.get(field)).unwrap_or(0.0);
    let due = price + changed + payment.get("aside").and_then(Value::as_f64).unwrap_or(0.0) - of("discount") - of("paid") + of("goesBack");
    let currency = paid.and_then(|p| str_of(p, "currency")).unwrap_or("");
    let mut next = payment.clone();
    let all_back = of("paid") > 0.0 && of("refunded") >= of("paid");
    set(&mut next, "status", json!(if due > 0.0 { "part-paid" } else if all_back { "refunded" } else { "paid" }));
    set(&mut next, "due", if due > 0.0 { money(due, currency) } else { Value::Null });
    next
}

pub fn asked_now(payment: &Value, pays_for: &[BookingRow]) -> Value {
    let Some(first) = pays_for.iter().find(|r| r.status != "cancelled") else { return payment.clone() };
    let mut next = payment.clone();
    if let Some(next) = next.as_object_mut() {
        next.retain(|key, _| key != "goesBack" && key != "aside");
    }
    let mut due = amount_micros(with_due(&next, pays_for).get("due")).unwrap_or(0.0);
    if let Some(each) = amount_micros(payment.get("depositEach")) {
        let dates = if first.recurrence.is_some() { live_dates(first).map_or(1, |on| on.iter().filter(|o| !visits::paid_by_visit(first, o.original_date.as_deref())).count()) } else { 1 };
        let lines = pays_for.iter().filter(|r| r.status != "cancelled").flat_map(|r| r.lines.as_array().into_iter().flatten());
        let products: f64 = lines.filter(|l| l["kind"] == "product").filter_map(|l| amount_micros(l.get("amount"))).sum();
        let deposit = each * first.seats as f64 * dates as f64 + products;
        due = if deposit > 0.0 { due.min(deposit) } else { due };
    }
    let currency = pays_for.iter().find_map(|r| str_of(&r.total, "currency")).unwrap_or("");
    set(&mut next, "status", json!(if due > 0.0 { "pending" } else { "none" }));
    set(&mut next, "due", if due > 0.0 { money(due, currency) } else { Value::Null });
    next
}

pub fn following(payment: &Value, payer: &Value) -> Value {
    let mut next = payment.clone();
    for field in ["status", "refunded"] {
        set(&mut next, field, payer.get(field).cloned().unwrap_or(Value::Null));
    }
    if let Some(next) = next.as_object_mut().filter(|_| payer.get("byHand").is_none()) {
        next.shift_remove("byHand");
    }
    next
}

pub async fn tell_visit(ctx: &Ctx, db: &Db, place: &Place, payer: &BookingRow) -> Result<(), Error> {
    let others: Vec<BookingRow> = whole_visit(db, place, &payer.id).await?.into_iter().filter(|r| r.id != payer.id && !same_value(&following(&r.payment, &payer.payment), &r.payment)).collect();
    let versions = lock_records(db, place, &others.iter().map(|r| r.id.clone()).collect::<Vec<_>>()).await?;
    for other in others {
        let mut next = other.clone();
        next.payment = following(&other.payment, &payer.payment);
        let saved = update_booking(db, place, &next, ctx.now()).await?;
        log_booking(ctx, Some(&Versioned { version: versions.get(&other.id).copied().unwrap_or(1), row: other }), &saved)?;
    }
    Ok(())
}

pub async fn keep_visit_due(ctx: &Ctx, db: &Db, place: &Place, visit_id: &str) -> Result<Option<BookingRow>, Error> {
    let visit = whole_visit(db, place, visit_id).await?;
    let alone = if visit.is_empty() { load_booking(db, place, visit_id).await? } else { None };
    let Some(payer) = visit.iter().chain(&alone).find(|r| r.id == visit_id) else { return Ok(None) };
    let mut next = payer.clone();
    if alone.is_none() && matches!(str_of(&next.payment, "status"), Some("paid" | "part-paid")) {
        next.payment = with_due(&next.payment, &visit);
    } else if alone.is_none() && unpaid(&next) {
        next.payment = asked_now(&next.payment, &visit);
    }
    if !payer.payment["restFailedAt"].is_null() && visit.iter().chain(&alone).all(|r| r.status == "cancelled") {
        raise(ctx, "calendars.booking.rest-paid", &payer.id, json!({ "bookingId": payer.id, "attentionResolved": rest_failed_key(&payer.id) }));
    }
    if same_value(&next.payment, &payer.payment) {
        keep_row_events(db, payer, ctx.now()).await?;
        return Ok(None);
    }
    if next.payment.get("restInvoiceId").is_some_and(madops_base::js::truthy) {
        set(&mut next.payment, "restFailedAt", Value::Null);
    }
    let versions = lock_records(db, place, std::slice::from_ref(&payer.id)).await?;
    let saved = update_booking(db, place, &next, ctx.now()).await?;
    log_booking(ctx, Some(&Versioned { row: payer.clone(), version: versions.get(&payer.id).copied().unwrap_or(1) }), &saved)?;
    tell_visit(ctx, db, place, &saved.row).await?;
    Ok(Some(saved.row))
}

pub fn amount_micros(v: Option<&Value>) -> Option<f64> {
    v.filter(|v| !v.is_null()).and_then(|m| m.get("amountMicros")).and_then(Value::as_f64)
}

async fn payment_report(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let view = &crate::tools::common::booking_view(&ctx).await?;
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
    let mut paid_by = strings_of(input.get("paymentIds"));
    if paid_by.is_empty() {
        paid_by.extend(payment_id.clone());
    }
    let payment_ids = strings_of(row.payment.get("paymentIds"));
    if status == "failed" || (status == "paid" && payment_id.as_ref().is_some_and(|p| payment_ids.contains(p))) {
        let mut out = booking_out_at(view, &row, &[]);
        set(&mut out, "refund", Value::Null);
        return Ok(kept(&ctx, out));
    }
    let mut next = row.clone();
    if status == "awaited" {
        let of = |v: Option<&Value>| amount_micros(v).unwrap_or(0.0);
        let (noted, off) = (of(row.payment.get("discount")), of(input.get("discount")));
        let on_product = of(input.get("discountOnProducts"));
        let changed = unpaid(&row) && (noted, on_products(&row)) != (off, on_product);
        if changed {
            set(&mut next.payment, "due", money(of(row.payment.get("due")) + noted - off, &amount_currency));
            set(&mut next.payment, "discount", money(off, &amount_currency));
            set(&mut next.payment, "productsOff", json!(on_product as i64));
            if let Some(payment) = next.payment.as_object_mut().filter(|_| off <= 0.0) {
                payment.shift_remove("discount");
            }
            let saved = update_booking(db, &place, &next, ctx.now()).await?;
            log_booking(&ctx, Some(&before), &saved)?;
        }
        let mut out = booking_out_at(view, &next, &[]);
        set(&mut out, "refund", Value::Null);
        return Ok(if changed { out } else { kept(&ctx, out) });
    }
    let others: Vec<BookingRow> = whole_visit(db, &place, &row.id).await?.into_iter().filter(|r| r.id != row.id).collect();
    let mut refund = Value::Null;
    let mut paid_after_cancel = false;
    let mut free = true;
    let now = ctx.now();
    if status == "refunded" {
        set(&mut next.payment, "status", json!("refunded"));
        set(&mut next.payment, "refunded", amount.clone());
    } else {
        let paid = amount_micros(row.payment.get("paid")).unwrap_or(0.0) + amount_micros(Some(&amount)).unwrap_or(0.0);
        let mut ids = payment_ids.clone();
        ids.extend(paid_by.iter().cloned());
        set(&mut next.payment, "paymentIds", json!(ids));
        set(&mut next.payment, "paid", money(paid, &amount_currency));
        set(&mut next.payment, "cardFor", input["cardFor"].clone());
        let (mut noted, brought) = (amount_micros(row.payment.get("discount")).unwrap_or(0.0), amount_micros(input.get("discount")).unwrap_or(0.0));
        if unpaid(&row) {
            let price = amount_micros(row.payment.get("due")).unwrap_or(0.0) + noted;
            noted = noted.min((price - paid - brought).max(0.0));
        }
        let on_product = on_products(&row).min(noted) + amount_micros(input.get("discountOnProducts")).unwrap_or(0.0);
        if on_product != on_products(&row) {
            set(&mut next.payment, "productsOff", json!(on_product as i64));
        }
        let off = noted + brought;
        if off > 0.0 {
            set(&mut next.payment, "discount", money(off, &amount_currency));
        } else if let Some(payment) = next.payment.as_object_mut() {
            payment.shift_remove("discount");
        }
        let everyone: Vec<BookingRow> = std::iter::once(&row).chain(others.iter()).cloned().collect();
        next.payment = with_due(&next.payment, &everyone);
        let lapsed: Vec<&BookingRow> = everyone.iter().filter(|r| r.status == "held" && r.hold_expires_at.is_none_or(|h| h <= now)).collect();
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
                free = still_free(&ctx, db, &place, r, now).await?;
            }
        }
        let own: Vec<String> = everyone.iter().map(|r| r.id.clone()).collect();
        let mut again = false;
        for r in everyone.iter().filter(|r| r.status == "held") {
            let time = [Occurrence { original_date: None, state: "booked", start: r.start_at, end: r.end_at }];
            let by = if r.hold_expires_at.is_some_and(|h| h > now) { "(source IN ('booking-page', 'embed', 'client-portal') OR made_by_agent IS NOT NULL)" } else { "true" };
            again = again || booked_then(db, &place, &r.calendar_id, (&r.contact_id, r.booked_for.as_deref()), &time, &own, &format!("status NOT IN ('cancelled', 'held') AND {by} AND {NOT_TRASHED}")).await?.is_some();
        }
        free = free && !again;
        if again {
            refund = json!({ "reason": "This time was booked and paid for again before this payment arrived, so this payment was given back." });
        } else if !free {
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
            let owed = amount_micros(with_due(&row.payment, &everyone).get("due")).unwrap_or(0.0) - amount_micros(input.get("discount")).unwrap_or(0.0);
            paid_after_cancel = everyone.iter().all(|r| r.status == "cancelled") || amount_micros(Some(&amount)).unwrap_or(0.0) > owed;
        }
    }
    let saved = update_booking(db, &place, &next, ctx.now()).await?;
    log_booking(&ctx, Some(&before), &saved)?;
    let booked = row.status == "held" && saved.row.status == "booked";
    let paid_online = PAID_RAISERS.contains(&ctx.tenant.principal.kind.as_str());
    if status != "paid" || paid_online {
        event(&format!("calendars.booking.payment-{status}"), booked);
    } else if booked {
        plan_confirmation(db, &row.id).await?;
    }
    if booked {
        hold_booked(&ctx, db, &place, &saved.row, paid_online).await?;
    }
    if paid_after_cancel && !paid_by.is_empty() {
        let cal = get_object(db, &place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
        for (i, id) in paid_by.iter().enumerate() {
            refund_due(&ctx, &saved.row, &cal.data, &RefundDueCause::PaidAfterCancel(id.clone(), (i + 1, paid_by.len())));
        }
    }
    for other in &others {
        let other_versions = lock_records(db, &place, std::slice::from_ref(&other.id)).await?;
        let mut follows = other.clone();
        follows.payment = following(&other.payment, &saved.row.payment);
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
        if other.status == "held" && changed.row.status == "booked" {
            hold_booked(&ctx, db, &place, &changed.row, paid_online).await?;
        }
    }
    let mut out = booking_out_at(view, &saved.row, &[]);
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

async fn payment_term(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (db, place) = (db_of(&ctx)?, place_of(&ctx.tenant)?);
    let rest = match load_booking(db, &place, str_of(&input, "bookingId").unwrap_or("")).await? {
        Some(row) => rest_to_pay(db, &place, &row, ctx.now()).await?,
        None => Value::Null,
    };
    Ok(json!({ "on": rest.get("on"), "refund": rest.get("refund") }))
}

fn told() -> z::Schema {
    z::string().optional().describe("Who hears of this change and how, their messages being on their way; say it as it is written. Left out when nothing changed.")
}

fn tell_contact() -> z::Schema {
    z::boolean().optional().describe("false, from staff: the Contact hears nothing of this change now, from the Calendar or a Workflow it starts; later reminders still go. calendars.bookings.tell-preview says how they would hear.")
}

pub fn agent_visitor(may_call: Vec<&'static str>, own_object: bool, token: Arc<dyn Fn(&Value) -> Option<PublicToken> + Send + Sync>) -> Option<VisitorEntry> {
    let mut entry = visitor_entry(token);
    entry.may_call = may_call;
    entry.own_object = own_object;
    Some(entry)
}

const LENGTH_ASKED: &str = "How long it lasts, when the Calendar offers several lengths and the customer chose one. Left out, it is the Calendar's usual length.";
const PLACES_ASKED: &str = "How many places they need, on a Calendar that takes several people at a time; 1 when left out.";

pub fn tools() -> Vec<Tool> {
    let page_token: Arc<dyn Fn(&Value) -> Option<PublicToken> + Send + Sync> = Arc::new(visitor_token);
    let service_add_on = madops_base::record::schemas::json_param(z::object([("calendarId", id()), ("addOnIds", z::array(id()).max(50))]));
    let mut create_fields: Vec<(&'static str, z::Schema)> = vec![("calendarId", id()), ("contactId", id().optional()), ("person", person().optional())];
    create_fields.extend(when());
    create_fields.extend([
        ("bookedFor", z::string().trim().min(1).max(200).optional().describe(BOOKED_FOR)),
        ("durationMinutes", z::number().int().positive().max(10_080.0).optional().describe(LENGTH_ASKED)),
        ("end", instant().optional()),
        ("endLocal", z::object([("date", local_date()), ("time", local_time())]).optional()),
        ("seats", z::number().int().positive().max(10_000.0).default(json!(1)).describe(PLACES_ASKED)),
        ("guests", z::array(z::object([("name", z::string().max(200)), ("email", email_address())])).max(50).default(json!([]))),
        ("userId", id().optional().describe("The team member the customer asked for (a User the Calendar books): the appointment is with them, and refused when they are not free. Left out, the Calendar gives it to whoever is free.")),
        ("resourceId", id().optional().describe("Which one of the Resources the Calendar picks from it uses. Staff only.")),
        ("recurrence", series_input().optional()),
        ("exceptDates", z::array(local_date()).optional()),
        ("onClosedDays", z::boolean().optional().describe("true: the series also books its dates on closed days, which refuse it otherwise.")),
        ("services", z::array(z::object([("calendarId", id()), ("addOnIds", z::array(id()).default(json!([])))])).max(10).optional().describe("A visit: several services of the service menu, one after another. With userId, the ones that team member takes are with them, the others with whoever is free.")),
        ("addOnIds", z::array(id()).optional()),
        ("productIds", z::array(id()).optional()),
        (
            "location",
            z::object([
                ("kind", z::enumeration(&["video", "phone", "address", "customer"])),
                ("phone", typed_phone().optional()),
                ("address", z::string().trim().max(500).optional().describe("Which of the Calendar's addresses, when it has several; for customer, where to go when it isn't the Contact's own address. Staff may give any other place with kind address, such as the property a viewing is at.")),
            ])
            .optional()
            .describe("Where they meet, one of the Calendar's locations (calendars.get) or an address staff give. When it has several, ask the person which; without it the first is used."),
        ),
        ("answers", z::record(z::string(), z::unknown()).optional()),
        ("opportunityId", id().optional().describe("The Opportunity (id from opportunities.list) this appointment is for: the two are linked, and the Opportunity lists it.")),
        ("title", z::string().trim().min(1).max(200).optional().describe("The appointment's own title; without one it reads as the Contact's name.")),
        ("consent", z::platform_field(z::boolean()).optional()),
        ("linkToken", bearer_text(z::platform_field(z::string().max(100))).optional()),
        ("pay", z::platform_field(z::enumeration(&["full", "deposit"])).optional()),
        ("source", z::platform_field(z::enumeration(&["booking-page", "embed"])).optional()),
        ("unproven", z::platform_field(z::boolean()).optional().describe("Whoever books may not be the Contact: nothing on file is used or told, and the answers stay on the appointment.")),
        ("confirmTotal", crate::schemas::money().optional().describe("What the booking was shown to cost; refused when the total changed since.")),
        ("useVisits", z::boolean().optional().describe("false: the class is paid for with money though visits of theirs would cover it.")),
        ("tellContact", tell_contact()),
        ("askDeposit", z::boolean().optional().describe("true, for a Calendar that takes a deposit: the confirmation also asks the Contact to pay it, with the link to its pay page. Left out, the confirmation asks for nothing; toPay has the link either way.")),
        ("cameFrom", z::platform_field(z::object([("page", z::string().max(2000)), ("referrer", z::string().max(2000).optional())])).optional()),
        ("visitorToken", bearer_text(z::platform_field(z::string().max(200))).optional()),
    ]);
    let booking_token: Arc<dyn Fn(&Value) -> Option<PublicToken> + Send + Sync> = Arc::new(|input: &Value| str_of(input, "token").map(booking_token_of));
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
        ("seriesStartsAt", local_time().optional().describe("For a series: the new start time of every occurrence, in the series' own zone (series.timeZone), keeping its exceptions.")),
        ("userIds", z::array(id()).max(20).optional().describe("Who it is with from now on, when the move also gives it to someone else; the time may stay the same. Staff only, and not for a series or a visit. Refused when one of them has something else on then. They, whoever did it before and the person booked are told.")),
        ("resourceIds", z::array(id()).max(20).optional().describe("The Resources (rooms, chairs, equipment) it uses from now on, in the same way.")),
        ("tellContact", tell_contact()),
        ("code", proof_secret(z::string().max(20), Some(VERIFY_USE)).optional()),
        ("token", bearer_text(z::string().min(1).max(200)).optional()),
    ]);
    let payment_input = z::object([
        ("bookingId", id()),
        ("checkoutId", id()),
        ("paymentId", id().optional()),
        ("paymentIds", z::array(id()).optional().describe("Every payment of its order, paymentId among them: a gift card may pay a part.")),
        ("status", z::enumeration(&["paid", "failed", "refunded", "awaited"]).describe("awaited: the payer chose to pay by cash or a transfer. It keeps the coupon and is asked for the rest, and nothing is paid.")),
        ("amount", money_schema()),
        ("discount", money_schema().optional()),
        ("discountOnProducts", money_schema().optional().describe("What of the discount came off the products sold with the booking.")),
        ("cardFor", money_schema().optional().describe("What the payer agreed to have charged to the same card later.")),
    ]);
    let payment_output = booking().extend([("refund", z::object([("reason", z::string())]).nullable())]);
    let takes_input = z::object([("bookingId", id())]);
    let takes_output = z::object([("bookingIds", z::array(id())), ("contactIds", z::array(id()))]);
    let create_output = booking_to_visitor_with_occurrences().extend([
        ("checkout", open_checkout().nullable()),
        ("toPay", to_pay_schema()),
        ("visit", z::array(booking_to_visitor()).default(json!([]))),
        ("told", told()),
        (
            "visits",
            z::object([("used", z::number().int()), ("left", z::number().int().nullable()), ("until", local_date().nullable()), ("dates", z::array(local_date()).optional())])
                .nullable()
                .default(Value::Null)
                .describe("The visits of theirs that paid for the class, and what is left (null: unlimited); null when money pays. dates: the appointments of a series they pay for, the earliest first; the price is for the others."),
        ),
    ]);
    vec![
        Tool {
            input: z::object([
                ("calendarId", id()),
                ("from", local_date()),
                ("to", local_date()),
                ("timeZone", known_time_zone().optional().describe("The booker's time zone, which slots are given in (the Calendar's when absent); a Calendar with a fixed zone always uses its own.")),
                ("durationMinutes", z::coerce_number().int().positive().max(10_080.0).optional().describe(LENGTH_ASKED)),
                ("seats", z::coerce_number().int().positive().optional().describe(PLACES_ASKED)),
                ("userId", id().optional().describe("The team member the customer asked for (a User the Calendar books): lists the times they are free. Left out, a time is listed when anyone is free.")),
                ("serviceIds", madops_base::record::list_param(id()).optional().describe("Further Calendars booked back to back after this one (a visit): only starts where they all fit are listed.")),
                ("addOnIds", madops_base::record::list_param(id()).optional().describe("Add-ons, which lengthen each slot.")),
                (
                    "serviceAddOns",
                    madops_base::record::list_param(service_add_on)
                        .optional()
                        .describe("A visit's add-ons by service, as calendars.bookings.create's services take them: each lengthens its own service, so one add-on two services share counts once for each it is picked under."),
                ),
                ("linkToken", bearer_text(z::string().max(100)).optional()),
                ("bookingId", id().optional().describe("An appointment to move: lists the starts calendars.bookings.reschedule takes for it, with its own Calendar, people, length and seats.")),
                ("occurrenceDate", local_date().optional().describe("With bookingId, for a series: the original local date of the occurrence to move.")),
                ("token", bearer_text(z::string().min(1).max(200)).optional()),
                ("start", z::platform_field(instant()).optional()),
                ("local", z::platform_field(json_param(local_when())).optional().describe("The day and time they asked for, worked out when they say it as from now, such as in two hours: the answer says whether it is free, and the nearest that are.")),
            ]),
            output: z::object([
                ("timeZone", z::string()),
                ("slots", z::array(slot())),
                ("full", z::array(slot()).optional().describe("Classes with no place left: they cannot be booked, but a person can wait for a place with calendars.waitlist.join.")),
                ("outsideHours", z::boolean().optional()),
                ("narrowedBy", hours_narrowed()),
            ]),
            visitor: agent_visitor(Vec::new(), false, Arc::new(|input: &Value| str_of(input, "token").map(booking_token_of).or_else(|| visitor_token(input)))),
            handler: handler(slots_list),
            ..defs::calendars_slots_list()
        },
        Tool {
            input: z::object(create_fields),
            output: create_output,
            visitor: agent_visitor(vec!["contacts.upsert", "consent.record", "consent.withdraw", "payments.checkouts.create", CLOSE_CHECKOUT, visits::VISITS_APPLY, VISITS_TIE], false, page_token),
            handler: handler(create),
            ..defs::calendars_bookings_create()
        },
        Tool {
            input: z::object([("id", id()), ("occurrenceDate", local_date().optional().describe("For a series: the original local date of the one occurrence to read (from its occurrences)."))]),
            output: booking_with_occurrences().extend([("contact", booked_contact()), ("ifCancelled", if_cancelled()), ("ifThisCancelled", if_cancelled().optional().describe("With occurrenceDate: the same for cancelling that appointment alone.")), ("ifFollowingCancelled", if_cancelled().optional().describe("With occurrenceDate: the same for cancelling it and every later one."))]),
            handler: handler(get),
            ..defs::calendars_bookings_get()
        },
        Tool {
            input: z::object([
                ("calendarId", id()),
                ("start", instant().optional()),
                ("local", json_param(local_when()).optional()),
                ("timeZone", known_time_zone().optional()),
                ("durationMinutes", z::coerce_number().int().positive().max(10_080.0).optional()),
                ("seats", z::coerce_number().int().positive().max(10_000.0).default(json!(1))),
                ("userId", id().optional()),
                ("contactId", id().optional()),
                ("recurrence", json_param(series_input())),
                ("exceptDates", list_param(local_date()).optional()),
                ("onClosedDays", z::boolean().optional().describe("true: total, due and the visits count the dates on closed days too.")),
            ]),
            output: z::object([
                ("occurrences", z::array(z::object([("originalDate", local_date()), ("start", instant()), ("end", instant()), ("clash", z::boolean()), ("closed", z::boolean()), ("visit", z::boolean())]))),
                ("each", money_schema().nullable()),
                ("total", money_schema().nullable()),
                ("due", money_schema().nullable()),
            ]),
            handler: handler(preview),
            ..defs::calendars_bookings_preview()
        },
        Tool {
            input: z::object(reschedule_fields),
            output: booking_to_visitor_with_occurrences().extend([("told", told())]),
            visitor: agent_visitor(vec![visits::VISITS_APPLY], true, booking_token.clone()),
            handler: handler(reschedule),
            ..defs::calendars_bookings_reschedule()
        },
        Tool {
            input: z::object([
                ("id", id()),
                ("occurrenceDate", local_date().optional().describe("For a series: the original local date of the occurrence to cancel (from calendars.bookings.get).")),
                ("scope", series_scope().optional().describe("For a series: 'this' occurrence (the default with occurrenceDate), 'following' (it and every later one) or 'all' (the whole series, the default without occurrenceDate, except for a customer or an AI agent talking to one, who are asked which they mean).")),
                ("keepSeats", z::number().int().positive().max(10_000.0).optional().describe("To give back only some places of a booking for several: how many it keeps. What was paid for the others goes back by the same rules.")),
                ("refund", z::boolean().optional().describe("true gives back what was paid for what is cancelled (or, with keepSeats, for the places given back) though the Calendar's refund rule keeps it. Left out, the rule decides; calendars.bookings.get says what it does.")),
                ("reason", z::string().max(1000).optional()),
                ("tellContact", tell_contact()),
                ("shownStart", instant().optional().describe("The start the customer's page showed, a visit's first service's: refused, with nothing cancelled, when it starts at another time now.")),
                ("shownRefund", crate::schemas::money().optional().describe("What the customer's page said goes back: refused, with nothing cancelled, when it is less now.")),
                ("code", proof_secret(z::string().max(20), Some(VERIFY_USE)).optional()),
                ("token", bearer_text(z::string().min(1).max(200)).optional()),
            ]),
            output: booking_to_visitor_with_occurrences().extend([("told", told()), ("wasPaid", z::object([("amount", money_schema()), ("deposit", z::boolean()), ("goes", z::enumeration(&["kept", "team"]))]).optional().describe("Told to a Live AI agent only: what was paid for what is cancelled, and whether none of it goes back or the team is to say."))]),
            visitor: agent_visitor(vec![CLOSE_CHECKOUT, visits::VISITS_APPLY, "payments.payments.refundable"], true, booking_token.clone()),
            handler: handler(cancel),
            ..defs::calendars_bookings_cancel()
        },
        Tool {
            input: z::object([("id", id()), ("occurrenceDate", local_date().optional()), ("shownStart", instant().optional().describe("The start the page showed, a visit's first service's: when it starts at another time now, nothing is saved and confirmed is false.")), ("token", bearer_text(z::string().min(1).max(200)))]),
            output: z::object([("confirmed", z::boolean())]),
            visitor: agent_visitor(Vec::new(), true, booking_token),
            handler: handler(confirm),
            ..defs::calendars_bookings_confirm()
        },
        Tool {
            input: z::object([
                ("id", id()),
                ("status", z::string().trim().min(1).max(100).optional()),
                ("answers", z::record(z::string(), z::unknown()).optional()),
                ("opportunityId", id().nullable().optional().describe("The Opportunity (id from opportunities.list) this appointment is for; null unlinks it.")),
                ("title", z::string().trim().min(1).max(200).nullable().optional().describe("The appointment's own title; null: it reads as the Contact's name.")),
                ("bookedFor", z::string().trim().min(1).max(200).nullable().optional().describe("Who comes when it is not the Contact; null: the Contact comes.")),
                ("address", z::string().trim().min(1).max(500).optional().describe("The address to meet at instead, such as the property a viewing is at. Messages still to come and the person's own page show it.")),
                ("userIds", z::array(id()).min(1).max(20).optional().describe("Who does the appointment now, in place of whoever did; for a series, every occurrence. Refused when one of them has something else on then. They, whoever did it before and the person booked are told.")),
                ("contactId", id().optional().describe("The Contact it is for now, in place of whoever had it; a visit of several services and a series go whole. What was paid, written and planned stays with it. The new person is told they are booked, and whoever had it is told nothing.")),
                ("resourceIds", z::array(id()).max(20).optional().describe("The Resources (from calendars.resources.list) it takes now, in place of those it had. Refused when one of them is taken then.")),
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
                ("filter", z::enumeration(&["upcoming", "cancelled", "unpaid", "all"]).default(json!("upcoming")).describe("unpaid: those not paid for, or not in full, whether over or still to come.")),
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
                (SHARED, z::query_boolean().optional().describe("With contactId, true adds the appointments of the Opportunities that Contact is on, whoever they were booked for.")),
                ("opportunityId", id().optional().describe("One Opportunity's appointments only (those linked to it).")),
                ("status", z::string().max(100).optional()),
                ("search", z::string().trim().min(1).max(200).optional().describe("Words in the appointment's title or its Contact's name.")),
                ("sort", z::enumeration(&["start", "-start"]).default(json!("start")).describe("By start: soonest first (start) or latest first (-start).")),
                ("timeZone", known_time_zone().optional()),
                (
                    "expand",
                    z::enumeration(&["occurrences"])
                        .optional()
                        .describe("occurrences: a series answers one item per occurrence instead of one for the series, each with occurrenceDate and its own start, end and status; status, filter and dates then apply to each occurrence. A single booking's occurrenceDate is null."),
                ),
            ]), "search"),
            output: z::object([
                ("bookings", z::array(booking().extend([("contact", booked_contact()), ("display", z::object([("timeZone", z::string()), ("start", local_start())])), ("occurrenceDate", local_date().nullable().optional()), ("visitDue", money_schema().optional().describe("With filter unpaid, on the first service still on of a visit, unless its own payment.due says it: what the whole visit owes."))]))),
                ("cursor", z::string().nullable()),
                ("busy", z::array(z::object([("userId", id()), ("start", instant()), ("end", instant()), ("title", z::string().nullable())]))),
            ]),
            handler: madops_base::kit::list_query::query_as("search", handler(list)),
            ..defs::calendars_bookings_list()
        },
        Tool {
            input: z::object([
                ("filter", z::enumeration(&["upcoming", "cancelled", "unpaid", "all"]).default(json!("all"))),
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
                ("timeZone", known_time_zone().optional().describe("The zone from and to are days in; the Sub-account's own when absent. The file's times are always in the Sub-account's own.")),
            ]),
            output: z::object([("id", id()), ("status", z::enumeration(&["queued", "running", "finished"])), ("count", z::number().int()), ("fileId", id().nullable())]),
            handler: handler(export),
            ..defs::calendars_bookings_export()
        },
        Tool { input: payment_input.clone(), output: payment_output.clone(), handler: handler(payment_report), ..defs::calendars_bookings_payment_report() },
        Tool { input: payment_input, output: payment_output, handler: handler(payment_report), ..defs::calendars_bookings_payment_found() },
        Tool { input: takes_input.clone(), output: takes_output.clone(), handler: handler(payment_takes), ..defs::calendars_bookings_payment_takes() },
        Tool { input: takes_input.clone(), output: z::object([("on", local_date().nullable()), ("refund", crate::schemas::refund_term().nullable())]), handler: handler(payment_term), ..defs::calendars_bookings_payment_term() },
        Tool { input: takes_input, output: takes_output, handler: handler(payment_takes), ..defs::calendars_bookings_payment_found_takes() },
    ]
}

fn date_by() -> z::Schema {
    z::enumeration(&["appointment", "booked"]).default(json!("appointment")).describe(
        "Whether from and to are days of the appointment (the day it starts in; a series in every day its occurrences still run in) or of when it was booked. The booking Metrics count each occurrence of a series.",
    )
}
