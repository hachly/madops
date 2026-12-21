// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, NestedCallOptions, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::event_jobs::event_job_input;
use madops_base::json::iso_ms;
use madops_base::kit::reader_as;
use madops_base::record::country::{place_locale, user_time_zones};
use madops_base::record::fields::hidden_keys;
use madops_base::record::kinds::standard_values;
use madops_base::record::state::assignment_visibility;
use madops_base::record::{Place, db_of, place_of, rows, text};
use madops_base::seams::engine::{EventAt, ScheduledEventInput, schedule_event};
use madops_base::shared::hidden_addresses::hidden_addresses;
use madops_base::shared::js::{to_lower, trim};
use madops_base::tenant::{Principal, PrincipalKind};
use madops_base::tool::{Tool, handler};
use madops_base::z::{self, bounded_offset_instant};
use serde_json::{Map, Value, json};

use crate::availability::{OccurrenceRead, occurrence_of, occurrences_read};
use crate::booking::{
    BOOKING_KIND, BookingRow, NOTICE_FRESH_MS, RenderValues, booking_trashed, calendar_zone, email_html, load_booking, manage_link, render, row_zone_for_contact, take_under_contact, visible_booking, visit_manage_link,
    with_booking_links,
};
use crate::calendar::page_link;
use crate::defs;
use crate::schemas::{id, local_date};
use crate::store::{Find, Obj, get_object, kinds};
use crate::time::{rule_endless, spoken_for};
use crate::tools::common::{booking_origin, pass_on, str_of};
use crate::tools::elsewhere::PARKED_UNTIL;

pub const BOOKING_CREATED: &str = "calendars.booking.created";
pub const PAYMENT_PAID: &str = "calendars.booking.payment-paid";
pub const BOOKING_CANCELLED: &str = "calendars.booking.cancelled";
pub const BOOKING_RESCHEDULED: &str = "calendars.booking.rescheduled";
pub const BOOKING_STATUS_CHANGED: &str = "calendars.booking.status-changed";
pub const FOLLOW_UP_DUE: &str = "calendars.follow-up.due";
pub const CONFIRM_AGAIN: &str = "calendars.booking.confirm-again";

fn confirm_wait_key(booking_id: &str) -> String {
    format!("calendars.confirm-waits:{booking_id}")
}

pub async fn plan_confirmation(db: &Db, booking_id: &str) -> Result<(), Error> {
    let input = ScheduledEventInput {
        record_kind: Some(BOOKING_KIND.into()),
        record_id: Some(booking_id.to_owned()),
        data: Some(Map::new()),
        now: Some(0),
        ..ScheduledEventInput::new(confirm_wait_key(booking_id), CONFIRM_AGAIN, EventAt::Ms(0))
    };
    schedule_event(db, &input).await
}

pub async fn resume_confirmations(db: &Db, place: &Place, booking_ids: &[String]) -> Result<(), Error> {
    if booking_ids.is_empty() {
        return Ok(());
    }
    let keys: Vec<String> = booking_ids.iter().map(|id| confirm_wait_key(id)).collect();
    let waiting = rows(
        db,
        "SELECT record_id FROM engine.scheduled_event WHERE sub_account_id = $1 AND account_id = $2 AND key = ANY ($3::text[]) AND type = $4",
        &[text(&place.sub_account_id), text(&place.account_id), Param::array(&keys), text(CONFIRM_AGAIN)],
    )
    .await?;
    for w in &waiting {
        plan_confirmation(db, &w.string("record_id")).await?;
    }
    Ok(())
}

const PURPOSE: &str = "informational:bookings";
const NOTICE_DUE: &str = "calendars.notices.due";
const LISTED: usize = 8;
const GRACE_MS: i64 = 1_000;

fn truthy(v: Option<&Value>) -> bool {
    v.is_some_and(madops_base::js::truthy)
}

fn list_of(v: Option<&Value>) -> Vec<Value> {
    v.and_then(Value::as_array).cloned().unwrap_or_default()
}

fn ms(text: &str) -> Option<i64> {
    madops_base::js::date_parse(text)
}

async fn first_name_of(ctx: &Ctx, contact_id: &str) -> Result<String, Error> {
    let read = ctx.tools().call("contacts.get", json!({ "id": contact_id })).await?;
    Ok(read.data().and_then(|d| d.get("firstName")).and_then(Value::as_str).unwrap_or("").to_owned())
}

async fn staff_fields(ctx: &Ctx, user_id: &str, contact_id: &str) -> Result<(bool, bool), Error> {
    let user = Principal::new(PrincipalKind::User, user_id);
    if reader_as(ctx, user.clone(), "calendars.bookings.get").await?.is_none() {
        return Ok((false, false));
    }
    let Some(reader) = reader_as(ctx, user, "contacts.get").await? else { return Ok((false, false)) };
    let seen = assignment_visibility(&reader, db_of(ctx)?, &place_of(&ctx.tenant)?, &[contact_id.to_owned()]).await?;
    if seen.get(contact_id) != Some(&true) {
        return Ok((false, false));
    }
    Ok((!hidden_keys(&[], &reader.visibility).contains("firstName"), !hidden_addresses(&reader.visibility.hidden_fields).email))
}

async fn email_of(ctx: &Ctx, contact_id: &str) -> Result<Option<String>, Error> {
    let read = ctx.tools().call("contacts.get", json!({ "id": contact_id })).await?;
    Ok(read.data().and_then(|d| d.get("email")).and_then(Value::as_str).map(str::to_owned))
}

fn not_now(row: Option<&BookingRow>) -> Option<&'static str> {
    match row {
        None => Some("The booking is gone."),
        Some(r) if r.status == "cancelled" => Some("The booking is cancelled."),
        Some(r) if r.status == "held" => Some("The booking is held until it is paid; it is confirmed then."),
        Some(_) => None,
    }
}

#[derive(Clone)]
struct Notice {
    channel: String,
    channel_account_id: Option<String>,
    from: Option<String>,
    subject: String,
    body: String,
    key: String,
}

#[derive(Clone)]
struct Vals {
    first_name: String,
    at: i64,
    time_zone: String,
    calendar: String,
    location: String,
    link: String,
    manage_link: String,
    locale: Option<String>,
}

impl Vals {
    fn when(&self, at: i64) -> String {
        spoken_for(at, &self.time_zone, true, self.locale.as_deref())
    }

    fn in_zone(&self, zone: &str) -> Vals {
        Vals { time_zone: zone.to_owned(), ..self.clone() }
    }

    fn render(&self, body: &str) -> String {
        render(
            body,
            &RenderValues {
                first_name: &self.first_name,
                at: self.at,
                time_zone: &self.time_zone,
                calendar: &self.calendar,
                location: &self.location,
                link: &self.link,
                manage_link: Some(&self.manage_link),
                with_year: true,
                locale: self.locale.as_deref(),
            },
        )
    }
}

fn notice_of(c: &Value, subject: String, body: String, key: String) -> Notice {
    Notice { channel: str_of(c, "channel").unwrap_or("").to_owned(), channel_account_id: str_of(c, "channelAccountId").map(str::to_owned), from: str_of(c, "from").map(str::to_owned), subject, body, key }
}

fn subject_of(c: &Value, name: &str) -> String {
    match str_of(c, "subject") {
        Some(s) => s.to_owned(),
        None => format!("Your appointment: {name}"),
    }
}

fn confirmations_of(cal: &Value, values: &Vals) -> Vec<Notice> {
    let name = str_of(cal, "name").unwrap_or("");
    list_of(cal.get("confirmations"))
        .iter()
        .enumerate()
        .map(|(i, c)| notice_of(c, values.render(&subject_of(c, name)), values.render(str_of(c, "body").unwrap_or("")), format!("confirmation-{i}")))
        .collect()
}

fn on_each_channel(cal: &Value, subject: &str, body: &str, key: &str) -> Vec<Notice> {
    let mut out: Vec<Notice> = Vec::new();
    let mut channels: Vec<String> = Vec::new();
    for c in list_of(cal.get("confirmations")) {
        let at = format!("{}:{}", str_of(&c, "channel").unwrap_or(""), str_of(&c, "channelAccountId").unwrap_or(""));
        if channels.contains(&at) {
            continue;
        }
        channels.push(at.clone());
        out.push(notice_of(&c, subject.to_owned(), body.to_owned(), format!("{key}-{at}")));
    }
    out
}

fn own_messages(messages: &[Value], values: &Vals, key: &str) -> Vec<Notice> {
    messages.iter().enumerate().map(|(i, c)| notice_of(c, values.render(&subject_of(c, &values.calendar)), values.render(str_of(c, "body").unwrap_or("")), format!("{key}-{i}"))).collect()
}

fn manage_words(values: &Vals) -> String {
    if values.manage_link.is_empty() { String::new() } else { format!(" Change or cancel: {}", values.manage_link) }
}

fn moved_notice(cal: &Value, values: &Vals, event_id: &str) -> Vec<Notice> {
    if truthy(cal.get("rescheduleMessages")) {
        return own_messages(&list_of(cal.get("rescheduleMessages")), values, &format!("moved-{event_id}"));
    }
    let name = str_of(cal, "name").unwrap_or("");
    let body = format!("Your appointment for {name} has moved to {}.{}", values.when(values.at), manage_words(values));
    on_each_channel(cal, &format!("Your appointment moved: {name}"), &body, &format!("moved-{event_id}"))
}

fn cancelled_notice(cal: &Value, row: &BookingRow, values: &Vals) -> Vec<Notice> {
    if truthy(cal.get("cancellationMessages")) {
        return own_messages(&list_of(cal.get("cancellationMessages")), values, "cancellation-own");
    }
    let name = str_of(cal, "name").unwrap_or("");
    let body = format!("Your appointment for {name} on {} is cancelled.", values.when(row.start_at));
    on_each_channel(cal, &format!("Cancelled: {name}"), &body, "cancellation")
}

fn appointments_list(dates: &[String], endless: bool) -> Option<String> {
    if dates.len() < 2 {
        return None;
    }
    let shown: Vec<String> = dates.iter().take(LISTED).cloned().collect();
    let more = dates.len() - shown.len();
    let tail = if endless {
        "; and so on, with no end date".to_owned()
    } else if more > 0 {
        format!("; and {more} more")
    } else {
        String::new()
    };
    Some(format!("Your appointments: {}{tail}.", shown.join("; ")))
}

fn endless_series(row: &BookingRow) -> bool {
    row.recurrence.as_ref().is_some_and(|r| rule_endless(&r.rule))
}

fn with_series(notices: Vec<Notice>, row: &BookingRow, values: &Vals) -> Result<Vec<Notice>, Error> {
    if row.recurrence.is_none() {
        return Ok(notices);
    }
    let dates: Vec<String> = occurrences_read(&row.occurrence_source(), None)?.iter().filter(|o| !o.cancelled).map(|o| values.when(o.start)).collect();
    Ok(match appointments_list(&dates, endless_series(row)) {
        None => notices,
        Some(list) => notices.into_iter().map(|n| Notice { body: format!("{}\n\n{list}", n.body), ..n }).collect(),
    })
}

fn dates_of(items: &[Value], say: impl Fn(&Value) -> String) -> String {
    let shown: Vec<String> = items.iter().take(LISTED).map(say).collect();
    let more = items.len() - shown.len();
    format!("{}{}", shown.join("; "), if more > 0 { format!("; and {more} more") } else { String::new() })
}

fn change_notice(cal: &Value, n: &Value, values: &Vals, endless: bool) -> Vec<Notice> {
    let name = str_of(cal, "name").unwrap_or("");
    let when = |at: Option<&str>| -> String {
        match at {
            None => String::new(),
            Some(at) => values.when(ms(at).unwrap_or(i64::MIN)),
        }
    };
    let manage = manage_words(values);
    let items = list_of(n.get("items"));
    let kind = str_of(n, "kind").unwrap_or("");
    let id = str_of(n, "id").unwrap_or("");
    let whole = n.get("whole") == Some(&Value::Bool(true));
    let visit = n.get("visit").is_some();
    let service = |i: &Value| str_of(i, "service").unwrap_or(name).to_owned();
    if kind == "booked" {
        let listed = if visit {
            format!("Your visit: {}.", items.iter().map(|i| format!("{} at {}", service(i), when(str_of(i, "start")))).collect::<Vec<_>>().join("; "))
        } else {
            appointments_list(&items.iter().map(|i| when(str_of(i, "start"))).collect::<Vec<_>>(), endless && whole).unwrap_or_default()
        };
        return confirmations_of(cal, values)
            .into_iter()
            .map(|m| Notice { body: if listed.is_empty() { m.body.clone() } else { format!("{}\n\n{listed}", m.body) }, key: format!("{}-{id}", m.key), ..m })
            .collect();
    }
    let cancelled = kind == "cancelled";
    if visit {
        let services = items.iter().map(|i| format!("{} at {}", service(i), when(str_of(i, if cancelled { "previousStart" } else { "start" })))).collect::<Vec<_>>().join("; ");
        let key = format!("{}-{id}", if cancelled { "cancellation" } else { "moved" });
        let own = if cancelled { cal.get("cancellationMessages") } else { cal.get("rescheduleMessages") };
        if truthy(own) {
            return own_messages(&list_of(own), values, &key).into_iter().map(|m| Notice { body: format!("{}\n\nYour visit: {services}.", m.body), ..m }).collect();
        }
        return if cancelled {
            on_each_channel(cal, "Cancelled: your visit", &format!("Your visit is cancelled: {services}."), &key)
        } else {
            on_each_channel(cal, "Your visit moved", &format!("Your visit has moved: {services}.{manage}"), &key)
        };
    }
    if cancelled {
        if truthy(cal.get("cancellationMessages")) {
            return own_messages(&list_of(cal.get("cancellationMessages")), values, &format!("cancellation-{id}"));
        }
        let body = if items.is_empty() || (endless && whole) {
            format!("Your repeating appointment for {name} is cancelled.")
        } else if items.len() == 1 {
            format!("Your appointment for {name} on {} is cancelled.", when(items.first().and_then(|i| str_of(i, "previousStart"))))
        } else {
            format!("Your appointments for {name} on {} are cancelled.", dates_of(&items, |i| when(str_of(i, "previousStart"))))
        };
        return on_each_channel(cal, &format!("Cancelled: {name}"), &body, &format!("cancellation-{id}"));
    }
    if truthy(cal.get("rescheduleMessages")) {
        return own_messages(&list_of(cal.get("rescheduleMessages")), values, &format!("moved-{id}"));
    }
    let body = match items.first() {
        Some(first) if items.len() == 1 => format!("Your appointment for {name} has moved from {} to {}.{manage}", when(str_of(first, "previousStart")), when(str_of(first, "start"))),
        _ => format!("Your appointments for {name} have moved: {}.{manage}", dates_of(&items, |i| format!("{} is now {}", when(str_of(i, "previousStart")), when(str_of(i, "start"))))),
    };
    let subject = if items.len() == 1 { format!("Your appointment moved: {name}") } else { format!("Your appointments moved: {name}") };
    on_each_channel(cal, &subject, &body, &format!("moved-{id}"))
}

struct VisitService {
    cal: Obj,
    name: String,
    at: i64,
    location: String,
}

async fn visit_of(db: &Db, place: &Place, visit_id: &str) -> Result<Vec<VisitService>, Error> {
    let found = rows(
        db,
        "SELECT calendar_id, start_at, location FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND visit_id = $3 AND status <> 'cancelled' ORDER BY start_at, id",
        &[text(&place.sub_account_id), text(&place.account_id), text(visit_id)],
    )
    .await?;
    let mut out: Vec<VisitService> = Vec::new();
    for b in &found {
        let cal = get_object(db, place, kinds::CALENDAR, &b.string("calendar_id"), Find { lock: false, trash: true }).await?;
        let name = str_of(&cal.data, "name").unwrap_or("").to_owned();
        let location = b.value("location");
        out.push(VisitService { name, at: b.ms("start_at").unwrap_or(0), location: str_of(&location, "kind").unwrap_or("").to_owned(), cal });
    }
    Ok(out)
}

fn with_visit(notices: Vec<Notice>, visit: &[VisitService], values: &Vals) -> Vec<Notice> {
    if visit.len() < 2 {
        return notices;
    }
    let list = format!("Your visit: {}.", visit.iter().map(|v| format!("{} at {}", v.name, values.when(v.at))).collect::<Vec<_>>().join("; "));
    notices.into_iter().map(|n| Notice { body: format!("{}\n\n{list}", n.body), ..n }).collect()
}

fn add_all(into: &mut Vec<String>, more: &[String]) {
    for item in more {
        if !item.contains("Sent already") {
            into.push(item.clone());
        }
    }
}

#[derive(Default)]
struct Told {
    sent: usize,
    refused: Vec<String>,
}

fn answer(booking_id: Option<&str>, sent: usize, skipped: Option<String>) -> Value {
    json!({ "bookingId": booking_id, "sent": sent, "skipped": skipped })
}

async fn tell_changes(ctx: &Ctx, origin: Option<&str>, db: &Db, place: &Place, row: &BookingRow) -> Result<Value, Error> {
    let booking_id = row.id.as_str();
    let now = ctx.now();
    let fresh: Vec<Value> = list_of(Some(&row.notices))
        .into_iter()
        .filter(|n| str_of(n, "kind") != Some("follow-up") && str_of(n, "status") == Some("queued") && ms(str_of(n, "at").unwrap_or("")).is_some_and(|at| at > now - NOTICE_FRESH_MS))
        .collect();
    if fresh.is_empty() {
        return Ok(kept(ctx, answer(Some(booking_id), 0, Some("Its changes were told already.".into()))));
    }
    let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let extra = strings(cal.data.get("notifyEmails"));
    let first_name = first_name_of(ctx, &row.contact_id).await?;
    let contact_zone = row_zone_for_contact(db, place, row, &cal.data, now).await?;
    let mut sent = 0;
    let mut refused: Vec<String> = Vec::new();
    for n in &fresh {
        let kind = str_of(n, "kind").unwrap_or("");
        let cancelled = kind == "cancelled";
        let own = if cancelled { cal.data.get("cancellationMessages") } else if kind == "booked" { None } else { cal.data.get("rescheduleMessages") };
        let items = list_of(n.get("items"));
        let first = items.first();
        let at = first.and_then(|f| str_of(f, if cancelled { "previousStart" } else { "start" })).map(str::to_owned);
        let values = Vals {
            first_name: first_name.clone(),
            at: match &at {
                None => row.start_at,
                Some(at) => ms(at).unwrap_or(i64::MIN),
            },
            time_zone: contact_zone.clone(),
            calendar: str_of(&cal.data, "name").unwrap_or("").to_owned(),
            location: str_of(&row.location, "kind").unwrap_or("").to_owned(),
            link: page_link(cal.slug.as_deref().unwrap_or("")),
            manage_link: visit_manage_link(db, place, row).await?,
            locale: place_locale(db, place).await?,
        };
        let what = if cancelled { "cancelled" } else if kind == "booked" { "booked" } else { "moved" };
        let confirms = n.get("staffOnly") != Some(&Value::Bool(true)) && (!list_of(cal.data.get("confirmations")).is_empty() || own.is_some_and(|o| !o.is_null()));
        let times: Vec<String> = items.iter().filter_map(|i| str_of(i, if cancelled { "previousStart" } else { "start" }).map(str::to_owned)).collect();
        let until = times.iter().fold(None::<String>, |m, t| match m {
            None => Some(t.clone()),
            Some(m) if ms(t).is_some_and(|tt| ms(&m).is_some_and(|mm| tt > mm)) => Some(t.clone()),
            keep => keep,
        });
        let visit = n.get("visit").is_some();
        let dates: Vec<String> = if visit { Vec::new() } else { items.iter().filter_map(|i| str_of(i, "date").filter(|d| !d.is_empty()).map(str::to_owned)).collect() };
        let mut truth = Map::new();
        truth.insert("bookingId".into(), json!(booking_id));
        truth.insert("kind".into(), json!(what));
        match (&at, visit, items.len()) {
            (Some(at), false, 1) => {
                truth.insert("start".into(), json!(at));
                if let Some(date) = first.and_then(|f| str_of(f, "date")).filter(|d| !d.is_empty()) {
                    truth.insert("originalDate".into(), json!(date));
                }
            }
            _ => {
                if let Some(until) = &until {
                    truth.insert("until".into(), json!(until));
                }
                if !dates.is_empty() {
                    truth.insert("dates".into(), json!(dates));
                }
                if n.get("whole") == Some(&Value::Bool(true)) {
                    truth.insert("whole".into(), json!(true));
                }
            }
        }
        let told = if confirms {
            let notices = change_notice(&cal.data, n, &values, endless_series(row));
            send_notices(ctx, origin, &row.contact_id, &notices, if cancelled { None } else { Some(&values.manage_link) }, Some(Value::Object(truth))).await?
        } else {
            Told::default()
        };
        let staff = email_staff(ctx, origin, &extra, what, &cal.data, &values, str_of(n, "id").unwrap_or(""), str_of(&row.location, "address"), row).await?;
        let guests = if confirms { email_guests(ctx, row, what, &cal.data, &values, str_of(n, "id").unwrap_or("")).await? } else { Told::default() };
        sent += told.sent + staff.sent + guests.sent;
        add_all(&mut refused, &told.refused);
        add_all(&mut refused, &staff.refused);
        add_all(&mut refused, &guests.refused);
    }
    if sent == 0 {
        let skipped = if refused.is_empty() { "Its changes were told already.".to_owned() } else { refused.join(" ") };
        return Ok(kept(ctx, answer(Some(booking_id), sent, Some(skipped))));
    }
    Ok(answer(Some(booking_id), sent, if refused.is_empty() { None } else { Some(refused.join(" ")) }))
}

fn strings(v: Option<&Value>) -> Vec<String> {
    list_of(v).iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()
}

fn booked_email(row: &BookingRow) -> Option<&str> {
    row.booked_as.get("email").and_then(Value::as_str)
}

#[allow(clippy::too_many_arguments)]
async fn email_staff(ctx: &Ctx, origin: Option<&str>, to: &[String], what: &str, cal: &Value, values: &Vals, key: &str, place: Option<&str>, row: &BookingRow) -> Result<Told, Error> {
    if to.is_empty() {
        return Ok(Told::default());
    }
    let (contact_id, booking_id) = (row.contact_id.as_str(), row.id.as_str());
    let booker = match booked_email(row) {
        Some(b) => Some(b.to_owned()),
        None => email_of(ctx, contact_id).await?,
    };
    let addresses: Vec<_> = to.iter().map(|address| to_lower(trim(address))).collect();
    let users = rows(
        db_of(ctx)?,
        "SELECT id, lower(email) AS email, deactivated_at IS NULL AS active FROM users WHERE account_id = $1 AND lower(email) = ANY($2::text[])",
        &[text(&ctx.tenant.account_id), Param::array(&addresses)],
    )
    .await?;
    let active: Vec<String> = users.iter().filter(|u| u.bool("active") == Some(true)).map(|u| u.string("id")).collect();
    let own_zones = user_time_zones(db_of(ctx)?, &ctx.tenant.account_id, &active).await?;
    let cal_zone = calendar_zone(cal, &row.time_zone);
    let word = match what {
        "booked" => "New Appointment",
        "moved" => "Appointment moved",
        _ => "Appointment cancelled",
    };
    let name = str_of(cal, "name").unwrap_or("");
    let verb = match what {
        "booked" => "is on",
        "moved" => "is now on",
        _ => "on",
    };
    let at_place = match place {
        Some(p) if !p.is_empty() => format!(", at {p}"),
        _ => String::new(),
    };
    let mut told = Told::default();
    let opened = match (origin, &ctx.tenant.sub_account_id) {
        (Some(origin), Some(sub)) if !booking_id.is_empty() => Some(format!("{origin}/s/{sub}/calendars/appointments/{booking_id}")),
        _ => None,
    };
    for (address, normalized) in to.iter().zip(&addresses) {
        let (mut show_name, mut show_email) = (true, true);
        let staff_user = users.iter().any(|u| u.string("email") == *normalized && u.bool("active") == Some(true));
        for user in users.iter().filter(|u| u.string("email") == *normalized) {
            if user.bool("active") != Some(true) {
                (show_name, show_email) = (false, false);
                break;
            }
            let (name, email) = staff_fields(ctx, &user.string("id"), contact_id).await?;
            show_name &= name;
            show_email &= email;
        }
        let who = if show_name && !values.first_name.is_empty() { format!("{}'s", values.first_name) } else { "An".to_owned() };
        let own_zone = users.iter().filter(|u| u.string("email") == *normalized && u.bool("active") == Some(true)).find_map(|u| own_zones.get(&u.string("id")));
        let when = values.in_zone(own_zone.unwrap_or(&cal_zone)).when(values.at);
        let body = with_booking_links(origin, &format!("{who} Appointment for {name} {verb} {when}{at_place}{}.", if what == "cancelled" { " is cancelled" } else { "" }));
        let notice = match &booker {
            Some(booker) if show_email => json!({ "replyTo": booker }),
            _ => json!({}),
        };
        let (text_body, html_body, system) = match opened.as_deref().filter(|_| staff_user && what != "cancelled") {
            Some(url) => (
                format!("{body}\n\nOpen the Appointment: {url}"),
                format!("{}\n{}", email_html(&body, None), madops_base::shared::email_layout::email_action_html("Open the Appointment", url)),
                json!({ "action": { "label": "Open the Appointment", "url": url } }),
            ),
            None => (body.clone(), email_html(&body, None), json!({})),
        };
        let result = ctx
            .tools()
            .call_with(
                "email.send",
                json!({ "to": address, "subject": format!("{word}: {name}"), "html": html_body, "text": text_body, "purpose": PURPOSE, "system": system, "notice": notice }),
                NestedCallOptions { key: Some(format!("staff-{key}-{address}")), ..Default::default() },
            )
            .await?;
        match result.into_result() {
            Ok(_) => told.sent += 1,
            Err(error) => told.refused.push(format!("{address}: {}", error.message)),
        }
    }
    Ok(told)
}

fn guest_host(row: &BookingRow, stored: &str) -> String {
    if madops_base::js::truthy(&row.booked_as) {
        return str_of(&row.booked_as, "firstName").unwrap_or("").to_owned();
    }
    let from_page = matches!(row.source.as_deref(), Some("booking-page") | Some("embed"));
    if from_page && row.link_id.is_none() { String::new() } else { stored.to_owned() }
}

async fn email_guests(ctx: &Ctx, row: &BookingRow, what: &str, cal: &Value, values: &Vals, key: &str) -> Result<Told, Error> {
    let guests = list_of(Some(&row.guests));
    if guests.is_empty() {
        return Ok(Told::default());
    }
    let named = guest_host(row, &values.first_name);
    let host = if named.is_empty() { "an".to_owned() } else { format!("{named}'s") };
    let when = values.in_zone(&calendar_zone(cal, &row.time_zone)).when(values.at);
    let word = match what {
        "booked" => "You are invited",
        "moved" => "Appointment moved",
        _ => "Cancelled",
    };
    let name = str_of(cal, "name").unwrap_or("");
    let mut told = Told::default();
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let own = standard_values(db, &place, "contact", std::slice::from_ref(&row.contact_id), &["email".to_owned()], false).await?;
    let mut seen: Vec<String> = Vec::new();
    if let Some(own) = own.get(&row.contact_id).and_then(|v| v.get("email")).and_then(Value::as_str) {
        if !trim(own).is_empty() {
            seen.push(to_lower(trim(own)));
        }
    }
    for guest in &guests {
        let address = to_lower(trim(str_of(guest, "email").unwrap_or("")));
        if address.is_empty() || seen.contains(&address) {
            continue;
        }
        seen.push(address.clone());
        let body = match what {
            "booked" => format!("You are a guest at {host} appointment for {name} on {when}."),
            "moved" => format!("You are a guest at {host} appointment for {name}, which has moved to {when}."),
            _ => format!("You were a guest at {host} appointment for {name} on {when}. It is cancelled."),
        };
        let result = ctx
            .tools()
            .call_with(
                "email.send",
                json!({ "to": address, "subject": format!("{word}: {name}"), "html": email_html(&body, None), "text": body, "purpose": PURPOSE, "system": {} }),
                NestedCallOptions { key: Some(format!("guest-{key}-{address}")), ..Default::default() },
            )
            .await?;
        match result.into_result() {
            Ok(_) => told.sent += 1,
            Err(error) => told.refused.push(format!("{address}: {}", error.message)),
        }
    }
    Ok(told)
}

async fn send_notices(ctx: &Ctx, origin: Option<&str>, contact_id: &str, notices: &[Notice], manage_path: Option<&str>, told: Option<Value>) -> Result<Told, Error> {
    let manage_url = match (origin, manage_path) {
        (Some(_), Some(path)) if !path.is_empty() => Some(with_booking_links(origin, path)),
        _ => None,
    };
    let mut out = Told::default();
    for m in notices {
        let body = with_booking_links(origin, &m.body);
        let email = m.channel == "email";
        let mut input = Map::new();
        input.insert("contactId".into(), json!(contact_id));
        input.insert("channel".into(), json!(m.channel));
        if let Some(account) = m.channel_account_id.as_deref().filter(|a| !a.is_empty()) {
            input.insert("channelAccountId".into(), json!(account));
        }
        if let (true, Some(from)) = (email, m.from.as_deref().filter(|f| !f.is_empty())) {
            input.insert("from".into(), json!(from));
        }
        if email {
            input.insert("subject".into(), json!(m.subject));
            input.insert("html".into(), json!(email_html(&body, manage_url.as_deref())));
            let action = manage_url.as_deref().filter(|url| body.contains(url)).map(|url| json!({ "label": "Change or cancel", "url": url }));
            input.insert("system".into(), action.map_or_else(|| json!({}), |action| json!({ "action": action })));
        }
        input.insert("body".into(), json!(body));
        input.insert("purpose".into(), json!(PURPOSE));
        if let Some(told) = &told {
            input.insert("stillDue".into(), json!({ "tool": NOTICE_DUE, "input": told }));
        }
        let result = ctx.tools().call_with("conversations.send", Value::Object(input), NestedCallOptions { key: Some(m.key.clone()), ..Default::default() }).await?;
        match result.into_result() {
            Ok(_) => out.sent += 1,
            Err(error) if error.code == ErrorCode::OperationInProgress => return Err(pass_on(error)),
            Err(error) => out.refused.push(format!("{}: {}", m.channel, error.message)),
        }
    }
    Ok(out)
}

async fn occurrence_follow_ups(ctx: &Ctx, origin: Option<&str>, db: &Db, place: &Place, row: &BookingRow) -> Result<Value, Error> {
    let booking_id = row.id.as_str();
    let nothing = |skipped: &str| Ok(kept(ctx, answer(Some(booking_id), 0, Some(skipped.to_owned()))));
    let now = ctx.now();
    let due_of = |n: &Value| ms(str_of(n, "dueAt").unwrap_or(""));
    let queued: Vec<Value> = list_of(Some(&row.notices))
        .into_iter()
        .filter(|n| str_of(n, "kind") == Some("follow-up") && str_of(n, "status") == Some("queued") && due_of(n).is_some_and(|d| d <= now + GRACE_MS))
        .collect();
    let latest = queued.iter().filter_map(due_of).max();
    let due: Vec<&Value> = queued.iter().filter(|n| due_of(n).is_some() && due_of(n) == latest).collect();
    let mut showed: Vec<(&Value, OccurrenceRead)> = Vec::new();
    for n in &due {
        let date = list_of(n.get("items")).first().and_then(|i| str_of(i, "date").map(str::to_owned));
        if let Some(occurrence) = occurrence_of(&row.occurrence_source(), date.as_deref())? {
            if occurrence.status == "showed" {
                showed.push((n, occurrence));
            }
        }
    }
    if showed.is_empty() {
        return nothing(if due.is_empty() { "No follow-up is due." } else { "The appointment is no longer marked showed." });
    }
    let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let messages = list_of(cal.data.get("followUp").and_then(|f| f.get("messages")));
    if messages.is_empty() {
        return nothing("The Calendar sends no follow-up.");
    }
    let first_name = first_name_of(ctx, &row.contact_id).await?;
    let contact_zone = row_zone_for_contact(db, place, row, &cal.data, now).await?;
    let mut sent = 0;
    let mut refused: Vec<String> = Vec::new();
    for (n, occurrence) in &showed {
        let values = Vals {
            first_name: first_name.clone(),
            at: occurrence.start,
            time_zone: contact_zone.clone(),
            calendar: str_of(&cal.data, "name").unwrap_or("").to_owned(),
            location: str_of(&row.location, "kind").unwrap_or("").to_owned(),
            link: page_link(cal.slug.as_deref().unwrap_or("")),
            manage_link: manage_link(&row.id, row.public_token.as_deref()),
            locale: place_locale(db, place).await?,
        };
        let told = send_notices(ctx, origin, &row.contact_id, &own_messages(&messages, &values, &format!("follow-up-{}", str_of(n, "id").unwrap_or(""))), None, None).await?;
        sent += told.sent;
        add_all(&mut refused, &told.refused);
    }
    if sent == 0 {
        return nothing(&if refused.is_empty() { "It was sent already.".to_owned() } else { refused.join(" ") });
    }
    Ok(answer(Some(booking_id), sent, if refused.is_empty() { None } else { Some(refused.join(" ")) }))
}

fn event_booking(input: &Value) -> Option<String> {
    if str_of(input, "recordKind") == Some(BOOKING_KIND) { str_of(input, "recordId").map(str::to_owned) } else { None }
}

async fn send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let place = &place;
    let ctx = &ctx;
    let booking_id = event_booking(&input);
    let nothing = |skipped: &str| Ok(kept(ctx, answer(booking_id.as_deref(), 0, Some(skipped.to_owned()))));
    let Some(booking_id) = booking_id.clone() else { return nothing("The event names no booking.") };
    let kind = str_of(&input, "type").unwrap_or("");
    let event_id = str_of(&input, "eventId").unwrap_or("");
    take_under_contact(db, place, &booking_id, false).await?;
    if booking_trashed(db, place, &booking_id).await? {
        if kind == BOOKING_CREATED || kind == PAYMENT_PAID || kind == CONFIRM_AGAIN {
            let parked = ScheduledEventInput {
                record_kind: Some(BOOKING_KIND.into()),
                record_id: Some(booking_id.clone()),
                data: Some(Map::new()),
                ..ScheduledEventInput::new(confirm_wait_key(&booking_id), CONFIRM_AGAIN, EventAt::Ms(PARKED_UNTIL))
            };
            schedule_event(db, &parked).await?;
        }
        return nothing("The booking is in the trash with its Contact; its confirmation waits for it to come back.");
    }
    let row = load_booking(db, place, &booking_id).await?;
    if kind == BOOKING_CANCELLED || kind == BOOKING_RESCHEDULED || kind == BOOKING_STATUS_CHANGED {
        if let Some(row) = row.as_ref().filter(|r| !r.notices.is_null()) {
            let origin = booking_origin(ctx).await?;
            return tell_changes(ctx, origin.as_deref(), db, place, row).await;
        }
    }
    if kind == BOOKING_STATUS_CHANGED {
        return nothing("A status change sends nothing.");
    }
    let cancelled = kind == BOOKING_CANCELLED;
    let rescheduled = kind == BOOKING_RESCHEDULED;
    let why = if cancelled {
        match &row {
            None => Some("The booking is gone."),
            Some(r) if r.status != "cancelled" => Some("The booking is not cancelled."),
            Some(_) => None,
        }
    } else {
        not_now(row.as_ref())
    };
    let row = match (why, row) {
        (None, Some(row)) => row,
        (why, _) => return nothing(why.unwrap_or("The booking is gone.")),
    };
    let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let own = if cancelled {
        cal.data.get("cancellationMessages")
    } else if rescheduled {
        cal.data.get("rescheduleMessages")
    } else {
        None
    };
    let own_truthy = truthy(own);
    let extra = strings(cal.data.get("notifyEmails"));
    let booking = !cancelled && !rescheduled;
    let sibling = booking && row.visit_id.as_ref().is_some_and(|v| *v != row.id);
    let visit = if booking && row.visit_id.as_deref() == Some(row.id.as_str()) { visit_of(db, place, &row.id).await? } else { Vec::new() };
    let has_confirmations = |cal: &Value| !list_of(cal.get("confirmations")).is_empty();
    let confirmer = if has_confirmations(&cal.data) { None } else { visit.iter().find(|v| has_confirmations(&v.cal.data)) };
    let words = confirmer.map_or(&cal.data, |c| &c.cal.data);
    if !has_confirmations(words) && !own_truthy && extra.is_empty() {
        return nothing(if cancelled { "The Calendar sends no confirmation, so no cancellation notice." } else { "The Calendar sends no confirmation." });
    }
    let first_name = first_name_of(ctx, &row.contact_id).await?;
    let values = Vals {
        first_name: first_name.clone(),
        at: row.start_at,
        time_zone: row_zone_for_contact(db, place, &row, &cal.data, ctx.now()).await?,
        calendar: str_of(&cal.data, "name").unwrap_or("").to_owned(),
        location: str_of(&row.location, "kind").unwrap_or("").to_owned(),
        link: page_link(cal.slug.as_deref().unwrap_or("")),
        manage_link: manage_link(&row.id, row.public_token.as_deref()),
        locale: place_locale(db, place).await?,
    };
    let confirmed = match confirmer {
        None => values.clone(),
        Some(c) => Vals { at: c.at, calendar: c.name.clone(), location: c.location.clone(), link: page_link(c.cal.slug.as_deref().unwrap_or("")), ..values.clone() },
    };
    let notices = if cancelled {
        cancelled_notice(&cal.data, &row, &values)
    } else if rescheduled {
        moved_notice(&cal.data, &values, event_id)
    } else if row.visit_id.as_deref() == Some(row.id.as_str()) {
        with_visit(confirmations_of(words, &confirmed), &visit, &values)
    } else {
        with_series(confirmations_of(&cal.data, &values), &row, &values)?
    };
    let origin = booking_origin(ctx).await?;
    let origin = origin.as_deref();
    let what = if cancelled {
        "cancelled"
    } else if rescheduled {
        "moved"
    } else {
        "booked"
    };
    let mut truth = Map::new();
    truth.insert("bookingId".into(), json!(booking_id));
    truth.insert("kind".into(), json!(what));
    if row.recurrence.is_none() && row.visit_id.is_none() {
        truth.insert("start".into(), json!(iso_ms(row.start_at)));
    }
    let quiet = sibling || (!has_confirmations(words) && !own_truthy);
    let told = if quiet { Told::default() } else { send_notices(ctx, origin, &row.contact_id, &notices, if cancelled { None } else { Some(&values.manage_link) }, Some(Value::Object(truth))).await? };
    let staff_key = if rescheduled {
        event_id.to_owned()
    } else if kind == PAYMENT_PAID || kind == CONFIRM_AGAIN {
        BOOKING_CREATED.to_owned()
    } else {
        kind.to_owned()
    };
    let staff = email_staff(ctx, origin, &extra, what, &cal.data, &values, &staff_key, str_of(&row.location, "address"), &row).await?;
    let guests = if quiet { Told::default() } else { email_guests(ctx, &row, what, &cal.data, &values, if rescheduled { event_id } else { what }).await? };
    let sent = told.sent + staff.sent + guests.sent;
    let mut refused: Vec<String> = told.refused;
    refused.extend(staff.refused);
    refused.extend(guests.refused);
    if sent == 0 {
        return nothing(&if refused.is_empty() { "Nothing was sent.".to_owned() } else { refused.join(" ") });
    }
    Ok(answer(Some(&booking_id), sent, if refused.is_empty() { None } else { Some(refused.join(" ")) }))
}

async fn follow_up(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let place = &place;
    let ctx = &ctx;
    let booking_id = event_booking(&input);
    let nothing = |skipped: &str| Ok(kept(ctx, answer(booking_id.as_deref(), 0, Some(skipped.to_owned()))));
    let Some(booking_id) = booking_id.clone() else { return nothing("The event names no booking.") };
    if input.get("missed") == Some(&Value::Bool(true)) {
        return nothing("The follow-up came due while the Sub-account was paused, so it was not sent late.");
    }
    if booking_trashed(db, place, &booking_id).await? {
        return nothing("The booking is in the trash with its Contact.");
    }
    if load_booking(db, place, &booking_id).await?.is_some() {
        take_under_contact(db, place, &booking_id, false).await?;
    }
    let Some(row) = load_booking(db, place, &booking_id).await? else { return nothing("The booking is gone.") };
    if row.recurrence.is_some() {
        let origin = booking_origin(ctx).await?;
        return occurrence_follow_ups(ctx, origin.as_deref(), db, place, &row).await;
    }
    if row.status != "showed" {
        return nothing("The booking is no longer marked showed.");
    }
    let cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let messages = list_of(cal.data.get("followUp").and_then(|f| f.get("messages")));
    if messages.is_empty() {
        return nothing("The Calendar sends no follow-up.");
    }
    let values = Vals {
        first_name: first_name_of(ctx, &row.contact_id).await?,
        at: row.start_at,
        time_zone: row_zone_for_contact(db, place, &row, &cal.data, ctx.now()).await?,
        calendar: str_of(&cal.data, "name").unwrap_or("").to_owned(),
        location: str_of(&row.location, "kind").unwrap_or("").to_owned(),
        link: page_link(cal.slug.as_deref().unwrap_or("")),
        manage_link: visit_manage_link(db, place, &row).await?,
        locale: place_locale(db, place).await?,
    };
    let origin = booking_origin(ctx).await?;
    let told = send_notices(ctx, origin.as_deref(), &row.contact_id, &own_messages(&messages, &values, "follow-up"), None, None).await?;
    if told.sent == 0 {
        return nothing(&if told.refused.is_empty() { "Nothing was sent.".to_owned() } else { told.refused.join(" ") });
    }
    Ok(answer(Some(&booking_id), told.sent, if told.refused.is_empty() { None } else { Some(told.refused.join(" ")) }))
}

async fn notice_due(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let booking_id = str_of(&input, "bookingId").unwrap_or("");
    let row = visible_booking(&ctx, db, &place, booking_id, false).await?.row;
    if booking_trashed(db, &place, booking_id).await? {
        return Ok(json!({ "due": false, "reason": "the appointment went to the trash with its Contact since it was written" }));
    }
    let source = row.occurrence_source();
    let gone = |date: &str| -> Result<bool, Error> { Ok(occurrence_of(&source, Some(date))?.is_none_or(|o| o.cancelled)) };
    let original_date = str_of(&input, "originalDate");
    let occurrence = match original_date {
        None => None,
        Some(date) => occurrence_of(&source, Some(date))?,
    };
    let cancelled = row.status == "cancelled" || match original_date {
        Some(date) => gone(date)?,
        None => false,
    };
    let named = str_of(&input, "start").map(|s| ms(s).unwrap_or(i64::MIN));
    let at = match named {
        Some(named) => Some(named),
        None => match str_of(&input, "until") {
            Some(until) => Some(ms(until).unwrap_or(i64::MIN)),
            None if row.recurrence.is_none() => Some(row.start_at),
            None => row.series_end_at,
        },
    };
    if str_of(&input, "kind") == Some("cancelled") {
        let dates = strings(input.get("dates"));
        let still = row.status == "cancelled"
            || (input.get("whole") != Some(&Value::Bool(true))
                && if original_date.is_some() {
                    cancelled
                } else if !dates.is_empty() {
                    let mut any = false;
                    for date in &dates {
                        if gone(date)? {
                            any = true;
                            break;
                        }
                    }
                    any
                } else {
                    row.recurrence.is_some()
                });
        if !still {
            return Ok(json!({ "due": false, "reason": "the appointment was booked again since it was written" }));
        }
    } else {
        if cancelled {
            return Ok(json!({ "due": false, "reason": "the appointment was cancelled since it was written" }));
        }
        let now = match &occurrence {
            Some(o) => Some(o.start),
            None if row.recurrence.is_none() => Some(row.start_at),
            None => None,
        };
        if let (Some(named), Some(now)) = (named, now) {
            if now != named {
                return Ok(json!({ "due": false, "reason": "the appointment was moved again since it was written" }));
            }
        }
    }
    if at.is_some_and(|at| at <= ctx.now()) {
        return Ok(json!({ "due": false, "reason": "the appointment's time has passed" }));
    }
    Ok(json!({ "due": true, "reason": null }))
}

pub fn tools() -> Vec<Tool> {
    let sent_output = || z::object([("bookingId", id().nullable()), ("sent", z::number().int()), ("skipped", z::string().nullable())]);
    vec![
        Tool { input: event_job_input(), output: sent_output(), handler: handler(send), ..defs::calendars_confirmations_send() },
        Tool { input: event_job_input(), output: sent_output(), handler: handler(follow_up), ..defs::calendars_follow_ups_send() },
        Tool {
            input: z::object([
                ("bookingId", id()),
                ("kind", z::enumeration(&["booked", "moved", "cancelled"])),
                ("start", bounded_offset_instant().optional()),
                ("originalDate", local_date().optional()),
                ("dates", z::array(local_date()).max(500).optional()),
                ("whole", z::boolean().optional()),
                ("until", bounded_offset_instant().optional()),
            ]),
            output: z::object([("due", z::boolean()), ("reason", z::string().nullable())]),
            handler: handler(notice_due),
            ..defs::calendars_notices_due()
        },
    ]
}
