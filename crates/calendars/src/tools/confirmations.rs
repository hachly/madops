// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::attention::fix_page;
use madops_base::context::{Ctx, NestedCallOptions, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::event_jobs::event_job_input;
use madops_base::json::iso_ms;
use madops_base::kit::reader_as;
use madops_base::record::country::{place_country, place_locale, user_languages, user_time_zones};
use madops_base::record::kinds::standard_values;
use madops_base::record::merge::without_item;
use madops_base::record::merge_fields::{MergeLookup, contact_merge_field};
use madops_base::record::{Place, db_of, invalid, one, not_found, place_of, rows, text};
use madops_base::seams::engine::{EventAt, ScheduledEventInput, schedule_event};
use madops_base::shared::hidden_addresses::hidden_addresses;
use madops_base::shared::js::{to_lower, trim};
use madops_base::shared::wall_clock::date_of;
use madops_base::shared::words::{counted, joined, labelled, language_of, long_day, money_said, sms_said, words};
use madops_base::tenant::{Principal, PrincipalKind};
use madops_base::tool::{Tool, handler};
use madops_base::z::{self, bounded_offset_instant};
use serde_json::{Map, Value, json};

use crate::availability::{OccurrenceRead, live, occurrence_of, occurrences_read};
use crate::booking::{
    BOOKING_KIND, BUSINESS_NAME, BookingRow, LinkReach, NOTICE_FRESH_MS, RenderValues, booked_contacts, booking_trashed, business_words, calendar_zone, email_html, given_out, home_zone, in_one_part, lacking, load_booking, location_words, manage_link, only_the_link, render, row_zone_for_contact, said_name, source_of, take_under_contact, template_of,
    visible_booking, visible_only, visit_manage_link, with_names,
    with_booking_links, with_join_link,
};
use crate::calendar::{default_said, page_link, ready_for_customers, unnamed};
use crate::defs;
use crate::schemas::{id, instant, local_date};
use crate::store::{Find, Obj, get_object, kinds};
use crate::sync::link_coming;
use crate::time::{MINUTE, locale_in, rule_endless, spoken_for};
use crate::tools::bookings::{raise, rest_to_pay};
use crate::tools::common::{booking_origin, pass_on, str_of};
use crate::tools::elsewhere::PARKED_UNTIL;

pub const BOOKING_CREATED: &str = "calendars.booking.created";
pub const PAYMENT_PAID: &str = "calendars.booking.payment-paid";
pub const BOOKING_CANCELLED: &str = "calendars.booking.cancelled";
const PLACES_GIVEN_BACK: &str = "calendars.booking.places-given-back";
pub const BOOKING_RESCHEDULED: &str = "calendars.booking.rescheduled";
pub const BOOKING_HANDED_OVER: &str = "calendars.booking.handed-over";
pub const BOOKING_STATUS_CHANGED: &str = "calendars.booking.status-changed";
pub const FOLLOW_UP_DUE: &str = "calendars.follow-up.due";
pub const CONFIRM_AGAIN: &str = "calendars.booking.confirm-again";
const LINK_MADE: &str = "calendars.booking.link-made";

fn confirm_wait_key(booking_id: &str) -> String {
    format!("calendars.confirm-waits:{booking_id}")
}

fn link_wait_key(booking_id: &str) -> String {
    format!("calendars.link-waits:{booking_id}")
}

async fn confirm_after(db: &Db, booking_id: &str, link_of: &str, wait_ms: i64) -> Result<(), Error> {
    let input = ScheduledEventInput {
        record_kind: Some(BOOKING_KIND.into()),
        record_id: Some(booking_id.to_owned()),
        data: Some(Map::new()),
        now: Some(0),
        ..ScheduledEventInput::new(confirm_wait_key(link_of), CONFIRM_AGAIN, EventAt::Ms(wait_ms))
    };
    schedule_event(db, &input).await
}

async fn tell_link(db: &Db, place: &Place, booking_id: &str, link_of: &str, until: i64) -> Result<(), Error> {
    let made = one(
        db,
        "SELECT location->>'videoUrl' IS NOT NULL AS made FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR SHARE",
        &[text(&place.sub_account_id), text(&place.account_id), text(link_of)],
    )
    .await?
    .is_some_and(|b| b.bool("made") == Some(true));
    let input = ScheduledEventInput {
        record_kind: Some(BOOKING_KIND.into()),
        record_id: Some(booking_id.to_owned()),
        data: Some(Map::new()),
        ..ScheduledEventInput::new(link_wait_key(link_of), LINK_MADE, EventAt::Ms(if made { 0 } else { until }))
    };
    schedule_event(db, &input).await
}

pub async fn plan_confirmation(db: &Db, booking_id: &str) -> Result<(), Error> {
    confirm_after(db, booking_id, booking_id, 0).await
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

pub async fn link_made(db: &Db, place: &Place, booking_id: &str) -> Result<(), Error> {
    let waiting = one(
        db,
        "SELECT record_id FROM engine.scheduled_event WHERE sub_account_id = $1 AND account_id = $2 AND key = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(&link_wait_key(booking_id))],
    )
    .await?;
    match waiting {
        Some(w) => tell_link(db, place, &w.string("record_id"), booking_id, 0).await,
        None => Ok(()),
    }
}

const LINK_WAIT_MS: i64 = 30_000;
pub const PURPOSE: &str = "informational:bookings";
const NOTICE_DUE: &str = "calendars.notices.due";
const SOONEST: [&str; 3] = ["sms", "whatsapp", "email"];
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

async fn first_name_of(ctx: &Ctx, row: &BookingRow) -> Result<String, Error> {
    if let Some(name) = row.greeted() {
        return Ok(name.to_owned());
    }
    let read = ctx.tools().call("contacts.get", json!({ "id": row.contact_id, "trashed": true })).await?;
    Ok(read.data().and_then(|d| d.get("firstName")).and_then(Value::as_str).unwrap_or("").to_owned())
}

async fn staff_fields(ctx: &Ctx, user_id: &str, row: &BookingRow) -> Result<(bool, bool, bool), Error> {
    let Some(reader) = reader_as(ctx, Principal::new(PrincipalKind::User, user_id), "calendars.bookings.get").await? else { return Ok((false, false, false)) };
    let (db, place) = (db_of(ctx)?, place_of(&ctx.tenant)?);
    if visible_only(&reader, db, &place, vec![row.clone()]).await?.is_empty() {
        return Ok((false, false, false));
    }
    let with = booked_contacts(&reader, db, &place, std::slice::from_ref(row)).await?;
    let shows = |key: &str| with.get(&row.id).is_some_and(|contact| contact.get(key).is_some());
    Ok((shows("firstName"), shows("email"), with.contains_key(&row.id)))
}

async fn email_of(ctx: &Ctx, contact_id: &str) -> Result<Option<String>, Error> {
    let read = ctx.tools().call("contacts.get", json!({ "id": contact_id, "trashed": true })).await?;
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
    to: Option<String>,
    subject: String,
    body: String,
    unnamed: Option<String>,
    template: Value,
    key: String,
    without: Vec<String>,
}

impl Notice {
    fn worded(self, words: impl Fn(String) -> String) -> Notice {
        Notice { body: words(self.body), unnamed: self.unnamed.map(words), ..self }
    }
}

#[derive(Clone)]
struct Vals {
    home: Option<String>,
    first_name: String,
    at: i64,
    time_zone: String,
    calendar: String,
    location: String,
    rest: Option<String>,
    pay: Option<String>,
    with: String,
    business: Arc<MergeLookup>,
    resource: String,
    link: String,
    manage_link: String,
    reach: LinkReach,
    locale: Option<String>,
}

impl Vals {
    fn on(&self, channel: &str) -> Vals {
        let manage_link = if self.reach.on(channel).1 { self.manage_link.clone() } else { String::new() };
        Vals { manage_link, ..self.clone() }
    }

    fn language(&self) -> &'static str {
        language_of(self.locale.as_deref())
    }

    fn say(&self, key: &str, values: &[(&str, &str)]) -> String {
        words(self.language(), key, values)
    }

    fn when(&self, at: i64) -> String {
        spoken_for(at, &self.time_zone, true, locale_in(self.language(), self.locale.as_deref()).as_deref(), self.home.as_deref())
    }

    fn service_at(&self, service: &str, at: i64) -> String {
        self.say("server.booking.serviceAt", &[("service", service), ("when", &self.when(at))])
    }

    fn joined(&self, items: &[String]) -> String {
        joined(self.language(), items)
    }

    fn named(&self, name: &str, business: Option<&str>) -> String {
        business.map_or_else(|| name.to_owned(), |business| self.say("server.booking.nameAt", &[("name", name), ("business", business)]))
    }

    fn in_zone(&self, zone: &str) -> Vals {
        Vals { time_zone: zone.to_owned(), ..self.clone() }
    }

    fn in_language(self, language: Option<&String>) -> Vals {
        match language {
            Some(language) => Vals { locale: locale_in(language_of(Some(language)), self.locale.as_deref()), ..self },
            None => self,
        }
    }

    fn values(&self) -> RenderValues<'_> {
        RenderValues {
            first_name: &self.first_name,
            at: self.at,
            time_zone: &self.time_zone,
            home: self.home.as_deref(),
            calendar: &self.calendar,
            location: &self.location,
            with: &self.with,
            business: &self.business,
            resource: &self.resource,
            link: &self.link,
            manage_link: Some(&self.manage_link),
            with_year: true,
            locale: self.locale.as_deref(),
        }
    }

    fn render(&self, body: &str) -> String {
        render(body, &self.values())
    }

    fn saved(&self, field: &str, words: &str) -> String {
        match default_said(field, words, self.language()) {
            Some(ours) => Vals { locale: locale_in(self.language(), self.locale.as_deref()), ..self.clone() }.render(&ours),
            None => self.render(words),
        }
    }
}

fn notice_of(c: &Value, values: &Vals, subject: String, body: String, key: String) -> Notice {
    let channel = str_of(c, "channel").unwrap_or("").to_owned();
    let to = values.reach.on(&channel).0.map(str::to_owned);
    Notice { channel, channel_account_id: str_of(c, "channelAccountId").map(str::to_owned), from: str_of(c, "from").map(str::to_owned), to, subject, body, unnamed: None, template: Value::Null, key, without: Vec::new() }
}

fn subject_of(c: &Value, values: &Vals) -> String {
    match str_of(c, "subject") {
        Some(saved) => values.saved("subject", saved),
        None => values.render(&values.say("server.booking.subject", &[("name", &values.calendar)])),
    }
}

fn confirmations_of(cal: &Value, values: &Vals) -> Vec<Notice> {
    own_messages(&list_of(cal.get("confirmations")), values, "confirmation").into_iter().map(|n| confirmed(n, values)).collect()
}

fn confirmed(n: Notice, values: &Vals) -> Notice {
    let linked = values.reach.on(&n.channel).1;
    let rest = values.rest.as_deref().filter(|_| n.channel == "email" && (linked || values.pay.is_none())).map(|rest| format!("\n{rest}")).unwrap_or_default();
    let pay = values.pay.as_deref().filter(|_| linked).map(|pay| format!("\n{pay}")).unwrap_or_default();
    n.worded(|words| with_join_link(words + &pay + &rest, &values.location, values.language()))
}

async fn pay_said(db: &Db, place: &Place, row: &BookingRow, locale: Option<&str>, now: i64) -> Result<Option<String>, Error> {
    let (due, checkout) = (&row.payment["due"], &row.payment["checkout"]);
    let asks = matches!(source_of(row).as_str(), Some("staff" | "ai-agent" | "workflow" | "app")) && str_of(&row.payment, "status") == Some("pending");
    let ends = str_of(checkout, "expiresAt").and_then(ms).filter(|ends| asks && *ends > now);
    let (Some(ends), Some(micros), Some(url)) = (ends, due["amountMicros"].as_f64(), str_of(checkout, "url")) else { return Ok(None) };
    let language = language_of(locale);
    let deposit = row.total["amountMicros"].as_f64().is_some_and(|total| total > micros);
    let amount = money_said(language, micros as i64, str_of(due, "currency").unwrap_or(""));
    if ends >= row.start_at {
        return Ok(Some(words(language, if deposit { "server.booking.payDeposit" } else { "server.booking.payPrice" }, &[("amount", &amount), ("link", url)])));
    }
    let day = long_day(language, date_of(ends, &row.time_zone).as_str(), place_country(db, place).await?.as_deref());
    Ok(Some(words(language, if deposit { "server.booking.payDepositBy" } else { "server.booking.payPriceBy" }, &[("amount", &amount), ("day", &day), ("link", url)])))
}

async fn rest_said(db: &Db, place: &Place, row: &BookingRow, asked: bool, locale: Option<&str>, (zone, home): (&str, Option<&str>), now: i64) -> Result<Option<String>, Error> {
    if !asked && str_of(&row.payment, "status") == Some("pending") {
        return Ok(None);
    }
    let rest = rest_to_pay(db, place, row, now).await?;
    if rest.is_null() {
        return Ok(None);
    }
    let language = language_of(locale);
    let amount = money_said(language, rest["amount"]["amountMicros"].as_f64().unwrap_or(0.0) as i64, str_of(&rest["amount"], "currency").unwrap_or(""));
    let said = match str_of(&rest, "on") {
        Some(day) => words(language, "server.booking.restOn", &[("amount", &amount), ("day", &long_day(language, day, place_country(db, place).await?.as_deref()))]),
        None if rest["byInvoice"] == true => words(language, "server.booking.restInvoice", &[("amount", &amount)]),
        None => words(language, "server.booking.restAt", &[("amount", &amount)]),
    };
    let Some(refund) = rest.get("refund") else { return Ok(Some(said)) };
    let term = match str_of(refund, "until").and_then(ms) {
        Some(until) => words(language, "server.booking.refundUntil", &[("when", &spoken_for(until, zone, true, locale_in(language, locale).as_deref(), home))]),
        None => words(language, "server.booking.depositKept", &[]),
    };
    Ok(Some(format!("{said}\n{term}")))
}

fn on_each_channel(cal: &Value, values: &Vals, subject: &str, body: impl Fn(Option<&str>) -> String, manage: bool, key: &str) -> Vec<Notice> {
    let mut out: Vec<Notice> = Vec::new();
    let mut channels: Vec<String> = Vec::new();
    for c in list_of(cal.get("confirmations")) {
        let at = format!("{}:{}", str_of(&c, "channel").unwrap_or(""), str_of(&c, "channelAccountId").unwrap_or(""));
        if channels.contains(&at) {
            continue;
        }
        channels.push(at.clone());
        let business = (values.business)(BUSINESS_NAME, None);
        let manage = if manage { manage_words(&values.on(str_of(&c, "channel").unwrap_or(""))) } else { String::new() };
        let words = |business: Option<&str>| body(business) + &manage;
        out.push(Notice { unnamed: Some(words(None)), ..notice_of(&c, values, subject.to_owned(), words(business.as_deref()), format!("{key}-{at}")) });
    }
    out
}

pub fn soonest_ways(messages: Option<&Value>) -> Vec<Value> {
    let channel = |c: &Value| str_of(c, "channel").unwrap_or("").to_owned();
    let mut ways: Vec<Value> = Vec::new();
    for c in list_of(messages) {
        if !ways.iter().any(|w| w["channel"] == c["channel"] && w["channelAccountId"] == c["channelAccountId"]) {
            ways.push(c);
        }
    }
    for c in SOONEST {
        if !ways.iter().any(|w| channel(w) == c) {
            ways.push(json!({ "channel": c }));
        }
    }
    ways.sort_by_key(|w| SOONEST.iter().position(|c| channel(w) == *c));
    ways
}

fn called_off(cal: &Value) -> Value {
    let mut out = cal.clone();
    let own = cal.get("cancellationMessages");
    if let Some(words) = list_of(own).first() {
        let ways = soonest_ways(own).into_iter().map(|w| if w["body"].is_string() { w } else { json!({ "channel": w["channel"], "subject": words["subject"], "body": words["body"] }) });
        out["cancellationMessages"] = ways.collect();
    } else if !truthy(own) && !list_of(cal.get("confirmations")).is_empty() {
        out["confirmations"] = Value::Array(soonest_ways(cal.get("confirmations")));
    }
    out
}

fn own_messages(messages: &[Value], values: &Vals, key: &str) -> Vec<Notice> {
    let of = |(i, c): (usize, &Value)| {
        let said = values.on(str_of(c, "channel").unwrap_or(""));
        let body = said.saved("body", str_of(c, "body").unwrap_or(""));
        if said.manage_link.is_empty() && only_the_link(c, &body) {
            return None;
        }
        Some(Notice {
            template: Value::Object(template_of(c, |words| said.render(words))),
            unnamed: str_of(c, "body").and_then(unnamed).map(|words| said.saved("body", words)),
            without: lacking(c, &said.values()),
            ..notice_of(c, &said, subject_of(c, &said), body, format!("{key}-{i}"))
        })
    };
    messages.iter().enumerate().filter_map(of).collect()
}

fn manage_words(values: &Vals) -> String {
    if values.manage_link.is_empty() { String::new() } else { format!(" {}", labelled(values.language(), &values.say("server.booking.manageAction", &[]), &values.manage_link)) }
}

fn moved_notice(cal: &Value, values: &Vals, event_id: &str) -> Vec<Notice> {
    if truthy(cal.get("rescheduleMessages")) {
        return own_messages(&list_of(cal.get("rescheduleMessages")), values, &format!("moved-{event_id}"));
    }
    let name = str_of(cal, "name").unwrap_or("");
    let to = values.when(values.at);
    let body = |business: Option<&str>| values.say("server.booking.movedTo", &[("name", &values.named(name, business)), ("when", &to)]);
    on_each_channel(cal, values, &values.say("server.booking.movedSubject", &[("name", name)]), body, true, &format!("moved-{event_id}"))
}

fn link_notice(cal: &Value, values: &Vals) -> Vec<Notice> {
    let link = values.say("server.booking.joinCall", &[("link", &values.location)]);
    let when = values.when(values.at);
    let body = |business: Option<&str>| values.say("server.booking.defaultBody", &[("name", &values.named(&values.calendar, business)), ("when", &when), ("place", &link)]);
    on_each_channel(cal, values, &values.say("server.booking.subject", &[("name", &values.calendar)]), body, false, "link")
}

fn cancelled_notice(cal: &Value, row: &BookingRow, values: &Vals) -> Vec<Notice> {
    if truthy(cal.get("cancellationMessages")) {
        return own_messages(&list_of(cal.get("cancellationMessages")), values, "cancellation-own");
    }
    let name = str_of(cal, "name").unwrap_or("");
    let when = values.when(row.start_at);
    let body = |business: Option<&str>| values.say("server.booking.cancelled", &[("name", &values.named(name, business)), ("when", &when)]);
    on_each_channel(cal, values, &values.say("server.booking.cancelledSubject", &[("name", name)]), body, false, "cancellation")
}

fn appointments_list(dates: &[String], endless: bool, values: &Vals) -> Option<String> {
    if dates.len() < 2 {
        return None;
    }
    Some(if endless {
        values.say("server.booking.listEndless", &[("dates", &values.joined(&dates[..dates.len().min(LISTED)]))])
    } else {
        values.say("server.booking.list", &[("dates", &listed(dates, values))])
    })
}

fn listed(items: &[String], values: &Vals) -> String {
    let shown = values.joined(&items[..items.len().min(LISTED)]);
    if items.len() > LISTED { counted(values.language(), "server.booking.andMore", (items.len() - LISTED) as u64, &[("dates", &shown)]) } else { shown }
}

fn endless_series(row: &BookingRow) -> bool {
    row.recurrence.as_ref().is_some_and(|r| rule_endless(&r.rule))
}

fn with_series(notices: Vec<Notice>, row: &BookingRow, values: &Vals) -> Result<Vec<Notice>, Error> {
    if row.recurrence.is_none() {
        return Ok(notices);
    }
    let dates: Vec<String> = occurrences_read(&row.occurrence_source(), None)?.iter().filter(|o| !o.cancelled).map(|o| values.when(o.start)).collect();
    Ok(match appointments_list(&dates, endless_series(row), values) {
        None => notices,
        Some(list) => notices.into_iter().map(|n| n.worded(|words| format!("{words}\n\n{list}"))).collect(),
    })
}

fn change_notice(cal: &Value, n: &Value, values: &Vals, endless: bool) -> Vec<Notice> {
    let name = str_of(cal, "name").unwrap_or("");
    let when = |at: Option<&str>| -> String {
        match at {
            None => String::new(),
            Some(at) => values.when(ms(at).unwrap_or(i64::MIN)),
        }
    };
    let items = list_of(n.get("items"));
    let kind = str_of(n, "kind").unwrap_or("");
    let id = str_of(n, "id").unwrap_or("");
    let whole = n.get("whole") == Some(&Value::Bool(true));
    let visit = n.get("visit").is_some();
    let services = |key: &str| values.joined(&items.iter().map(|i| values.say("server.booking.serviceAt", &[("service", str_of(i, "service").unwrap_or(name)), ("when", &when(str_of(i, key)))])).collect::<Vec<_>>());
    let dates = |say: &dyn Fn(&Value) -> String| listed(&items.iter().map(say).collect::<Vec<_>>(), values);
    if kind == "booked" {
        let listed = if visit {
            values.say("server.booking.visit", &[("services", &services("start"))])
        } else {
            appointments_list(&items.iter().map(|i| when(str_of(i, "start"))).collect::<Vec<_>>(), endless && whole, values).unwrap_or_default()
        };
        return confirmations_of(cal, values)
            .into_iter()
            .map(|m| Notice { key: format!("{}-{id}", m.key), ..m }.worded(|words| if listed.is_empty() { words } else { format!("{words}\n\n{listed}") }))
            .collect();
    }
    if kind == "handed" {
        let with = ("with", values.with.as_str());
        let when = when(items.first().and_then(|i| str_of(i, "start")));
        let body = |business: Option<&str>| values.say("server.booking.handed", &[("name", &values.named(name, business)), ("when", &when), with]);
        return on_each_channel(cal, values, &values.say("server.booking.handedSubject", &[("name", name), with]), body, true, &format!("handed-{id}"));
    }
    if kind == "fewer" {
        let when = when(items.first().and_then(|i| str_of(i, "start")));
        let places = n["places"].as_u64().unwrap_or(1);
        let body = |business: Option<&str>| counted(values.language(), "server.booking.fewer", places, &[("name", &values.named(name, business)), ("when", &when)]);
        return on_each_channel(cal, values, &values.say("server.booking.fewerSubject", &[("name", name)]), body, true, &format!("fewer-{id}"));
    }
    let cancelled = kind == "cancelled";
    if visit {
        let services = services(if cancelled { "previousStart" } else { "start" });
        let services = [("services", services.as_str())];
        let visit_words = |key: &str, business: Option<&str>| match business {
            Some(business) => values.say(&format!("{key}At"), &[services[0], ("business", business)]),
            None => values.say(key, &services),
        };
        let key = format!("{}-{id}", if cancelled { "cancellation" } else { "moved" });
        let own = if cancelled { cal.get("cancellationMessages") } else { cal.get("rescheduleMessages") };
        if truthy(own) {
            let visit = values.say("server.booking.visit", &services);
            return own_messages(&list_of(own), values, &key).into_iter().map(|m| m.worded(|words| format!("{words}\n\n{visit}"))).collect();
        }
        return if cancelled {
            on_each_channel(cal, values, &values.say("server.booking.visitCancelledSubject", &[]), |business| visit_words("server.booking.visitCancelled", business), false, &key)
        } else {
            on_each_channel(cal, values, &values.say("server.booking.visitMovedSubject", &[]), |business| visit_words("server.booking.visitMoved", business), true, &key)
        };
    }
    if cancelled {
        if truthy(cal.get("cancellationMessages")) {
            return own_messages(&list_of(cal.get("cancellationMessages")), values, &format!("cancellation-{id}"));
        }
        let body = |business: Option<&str>| {
            let name = &values.named(name, business);
            if items.is_empty() || (endless && whole) {
                values.say("server.booking.repeatingCancelled", &[("name", name)])
            } else if items.len() == 1 {
                values.say("server.booking.cancelled", &[("name", name), ("when", &when(items.first().and_then(|i| str_of(i, "previousStart"))))])
            } else {
                values.say("server.booking.manyCancelled", &[("name", name), ("dates", &dates(&|i| when(str_of(i, "previousStart"))))])
            }
        };
        return on_each_channel(cal, values, &values.say("server.booking.cancelledSubject", &[("name", name)]), body, false, &format!("cancellation-{id}"));
    }
    if truthy(cal.get("rescheduleMessages")) {
        return own_messages(&list_of(cal.get("rescheduleMessages")), values, &format!("moved-{id}"));
    }
    let handed = n.get("handed") == Some(&Value::Bool(true)) && !values.with.is_empty();
    let body = |business: Option<&str>| {
        let name = &values.named(name, business);
        let said = match items.first() {
            Some(first) if items.len() == 1 => {
                let key = if handed { "server.booking.movedWith" } else { "server.booking.moved" };
                values.say(key, &[("name", name), ("from", &when(str_of(first, "previousStart"))), ("to", &when(str_of(first, "start"))), ("with", &values.with)])
            }
            _ => {
                let change = |i: &Value| values.say("server.booking.change", &[("from", &when(str_of(i, "previousStart"))), ("to", &when(str_of(i, "start")))]);
                values.say("server.booking.manyMoved", &[("name", name), ("changes", &dates(&change))])
            }
        };
        said
    };
    let subject = values.say(if items.len() == 1 { "server.booking.movedSubject" } else { "server.booking.manyMovedSubject" }, &[("name", name)]);
    on_each_channel(cal, values, &subject, body, true, &format!("moved-{id}"))
}

struct VisitService {
    booking_id: String,
    cal: Obj,
    name: String,
    at: i64,
    location: String,
}

async fn visit_of(db: &Db, place: &Place, visit_id: &str, language: &str) -> Result<Vec<VisitService>, Error> {
    let found = rows(
        db,
        "SELECT id, calendar_id, start_at, location FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND visit_id = $3 AND status <> 'cancelled' ORDER BY start_at, id",
        &[text(&place.sub_account_id), text(&place.account_id), text(visit_id)],
    )
    .await?;
    let mut out: Vec<VisitService> = Vec::new();
    for b in &found {
        let mut cal = get_object(db, place, kinds::CALENDAR, &b.string("calendar_id"), Find { lock: false, trash: true }).await?;
        ready_for_customers(db, place, &mut cal.data).await?;
        let name = str_of(&cal.data, "name").unwrap_or("").to_owned();
        let location = b.value("location");
        out.push(VisitService { booking_id: b.string("id"), name, at: b.ms("start_at").unwrap_or(0), location: location_words(&location, language), cal });
    }
    Ok(out)
}

fn with_visit(notices: Vec<Notice>, visit: &[VisitService], values: &Vals) -> Vec<Notice> {
    if visit.len() < 2 {
        return notices;
    }
    let list = values.say("server.booking.visit", &[("services", &values.joined(&visit.iter().map(|v| values.service_at(&v.name, v.at)).collect::<Vec<_>>()))]);
    notices.into_iter().map(|n| n.worded(|words| format!("{words}\n\n{list}"))).collect()
}

async fn calendar_said(db: &Db, place: &Place, row: &BookingRow, locale: Option<&str>) -> Result<Obj, Error> {
    let mut cal = get_object(db, place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    ready_for_customers(db, place, &mut cal.data).await?;
    cal.data["name"] = json!(said_name(row, str_of(&cal.data, "name").unwrap_or(""), language_of(locale)));
    Ok(cal)
}

async fn twin_stands(db: &Db, place: &Place, row: &BookingRow) -> Result<bool, Error> {
    if row.recurrence.is_some() || row.visit_id.is_some() {
        return Ok(false);
    }
    let found = rows(
        db,
        &format!(
            "SELECT 1 FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND calendar_id = $3 AND contact_id = $4 AND start_at = $5 AND id <> $6 AND booked_for IS NOT DISTINCT FROM $7 AND recurrence IS NULL AND status <> 'held' AND {}
              AND EXISTS (SELECT 1 FROM activity_log_lines l
                JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id AND e.action LIKE 'contacts.merge%'
                JOIN bookings stayed ON stayed.sub_account_id = $1 AND stayed.account_id = $2 AND stayed.id IN ($6::uuid, bookings.id) AND stayed.id <> l.record_id
               WHERE l.account_id = $2 AND l.sub_account_id = $1 AND l.record_kind = 'booking' AND l.record_id IN ($6::uuid, bookings.id)
                 AND l.before ->> 'contactId' <> l.after ->> 'contactId' AND (l.after ->> 'start')::timestamptz = $5 AND stayed.created_at < e.at
                 AND coalesce((SELECT t.before ->> 'contactId' = l.after ->> 'contactId' AND (t.before ->> 'start')::timestamptz = $5
                      FROM activity_log_lines t JOIN activity_log later ON later.account_id = t.account_id AND later.id = t.entry_id AND later.at > e.at
                     WHERE t.account_id = $2 AND t.sub_account_id = $1 AND t.record_kind = 'booking' AND t.record_id = stayed.id ORDER BY t.version_after LIMIT 1), true)
                 AND NOT EXISTS (SELECT 1 FROM activity_log_lines t WHERE t.account_id = l.account_id AND t.entry_id = l.entry_id AND t.record_kind = 'booking' AND t.record_id = stayed.id
                       AND t.before ->> 'contactId' = l.before ->> 'contactId'))
             LIMIT 1",
            live()
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(&row.calendar_id), text(&row.contact_id), text(&iso_ms(row.start_at)), text(&row.id), Param::from(row.booked_for.clone())],
    )
    .await?;
    Ok(!found.is_empty())
}

#[derive(Default)]
pub struct Told {
    pub sent: usize,
    refused: Vec<String>,
    went: Vec<String>,
}

fn answer(booking_id: Option<&str>, sent: usize, skipped: Option<String>) -> Value {
    json!({ "bookingId": booking_id, "sent": sent, "skipped": skipped })
}

async fn tell_changes(ctx: &Ctx, origin: Option<&str>, db: &Db, place: &Place, row: &BookingRow) -> Result<Value, Error> {
    let booking_id = row.id.as_str();
    let now = ctx.now();
    let happened = ctx.tenant.caused_at.as_deref().and_then(ms).unwrap_or(now);
    let fresh: Vec<Value> = list_of(Some(&row.notices))
        .into_iter()
        .filter(|n| str_of(n, "kind") != Some("follow-up") && str_of(n, "status") == Some("queued") && ms(str_of(n, "at").unwrap_or("")).is_some_and(|at| at > happened - NOTICE_FRESH_MS))
        .collect();
    if fresh.is_empty() {
        return Ok(kept(ctx, answer(Some(booking_id), 0, Some("Its changes were told already.".into()))));
    }
    let locale = place_locale(db, place).await?;
    let cal = calendar_said(db, place, row, locale.as_deref()).await?;
    let extra = strings(cal.data.get("notifyEmails"));
    let first_name = first_name_of(ctx, row).await?;
    let contact_zone = row_zone_for_contact(db, place, row, &cal.data, now).await?;
    let reach = LinkReach::of(db, place, row).await?;
    let mut sent = 0;
    let mut refused: Vec<String> = Vec::new();
    for n in &fresh {
        let kind = str_of(n, "kind").unwrap_or("");
        let cancelled = kind == "cancelled";
        let own = if cancelled { cal.data.get("cancellationMessages") } else if matches!(kind, "booked" | "handed" | "fewer") { None } else { cal.data.get("rescheduleMessages") };
        let items = list_of(n.get("items"));
        let first = items.first();
        let at = first.and_then(|f| str_of(f, if cancelled { "previousStart" } else { "start" })).map(str::to_owned);
        let start = at.as_deref().map_or(row.start_at, |at| ms(at).unwrap_or(i64::MIN));
        let pay = if kind == "booked" { pay_said(db, place, row, locale.as_deref(), now).await? } else { None };
        let values = Vals {
            first_name: first_name.clone(),
            at: start,
            home: home_zone(row, &cal.data),
            time_zone: contact_zone.clone(),
            calendar: str_of(&cal.data, "name").unwrap_or("").to_owned(),
            location: location_words(&row.location, language_of(locale.as_deref())),
            rest: if kind == "booked" { rest_said(db, place, row, pay.is_some(), locale.as_deref(), (&contact_zone, home_zone(row, &cal.data).as_deref()), now).await? } else { None },
            pay,
            with: with_names(db, place, row, start).await?.unwrap_or_default(),
            business: business_words(ctx, &cal.data).await?,
            resource: given_out(db, place, &cal.data, row).await?,
            link: page_link(cal.slug.as_deref().unwrap_or("")),
            manage_link: visit_manage_link(db, place, row).await?,
            reach: reach.clone(),
            locale: locale.clone(),
        };
        let what = if cancelled { "cancelled" } else if kind == "booked" { "booked" } else if kind == "fewer" { "fewer" } else { "moved" };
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
        let truth = Value::Object(truth);
        let due = still_news(overtaken(row, &truth, now)?, str_of(n, "at").and_then(ms).unwrap_or(happened), now);
        let told = if confirms && !(cancelled && twin_stands(db, place, row).await?) {
            let off = (cancelled && !n["class"].is_null()).then(|| called_off(&cal.data));
            let mut notices = change_notice(off.as_ref().unwrap_or(&cal.data), n, &values, endless_series(row));
            if let Some(count) = n["visitsBack"].as_u64() {
                let back = counted(values.language(), "server.booking.visitsBack", count, &[]);
                notices = notices.into_iter().map(|m| m.worded(|words| format!("{words} {back}"))).collect();
            }
            send_notices(ctx, origin, row, &notices, values.language(), if cancelled { None } else { Some(&values.manage_link) }, Some(truth), off.is_some()).await?
        } else {
            Told::default()
        };
        let class = n.get("class").and_then(Value::as_u64);
        let extra: &[String] = if class == Some(0) { &[] } else { &extra };
        let staff = if due && (kind != "handed" || class.is_some()) { email_staff(ctx, origin, extra, what, class, &cal.data, &values, str_of(n, "id").unwrap_or(""), str_of(&row.location, "address"), row).await? } else { Told::default() };
        if class.is_some() {
            let (status, why) = if told.sent > 0 || told.refused.is_empty() { ("sent", None) } else { ("failed", Some(told.refused.join(" "))) };
            notice_went(db, place, booking_id, str_of(n, "id").unwrap_or(""), &json!({ "status": status, "why": why })).await?;
        }
        let guests = if confirms && due && !matches!(kind, "handed" | "fewer") { email_guests(ctx, row, what, &cal.data, &values, str_of(n, "id").unwrap_or("")).await? } else { Told::default() };
        sent += told.sent + staff.sent + guests.sent;
        refused.extend([told.refused, staff.refused, guests.refused].into_iter().flatten());
    }
    if sent == 0 {
        let skipped = if refused.is_empty() { "Its changes were told already.".to_owned() } else { refused.join(" ") };
        return Ok(kept(ctx, answer(Some(booking_id), sent, Some(skipped))));
    }
    Ok(answer(Some(booking_id), sent, if refused.is_empty() { None } else { Some(refused.join(" ")) }))
}

async fn notice_went(db: &Db, place: &Place, booking_id: &str, notice_id: &str, went: &Value) -> Result<(), Error> {
    let sql = "UPDATE bookings SET notices = (SELECT jsonb_agg(CASE WHEN n->>'id' = $4 THEN n || $5::jsonb ELSE n END ORDER BY at) FROM jsonb_array_elements(notices) WITH ORDINALITY t(n, at))
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND jsonb_array_length(notices) > 0";
    db.execute(sql, &[text(&place.sub_account_id), text(&place.account_id), text(booking_id), text(notice_id), Param::json(went)]).await?;
    Ok(())
}

fn strings(v: Option<&Value>) -> Vec<String> {
    list_of(v).iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()
}

fn booked_email(row: &BookingRow) -> Option<&str> {
    row.booked_as.get("email").and_then(Value::as_str)
}

#[allow(clippy::too_many_arguments)]
async fn email_staff(ctx: &Ctx, origin: Option<&str>, to: &[String], what: &str, class: Option<u64>, cal: &Value, values: &Vals, key: &str, place: Option<&str>, row: &BookingRow) -> Result<Told, Error> {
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
    let own_languages = user_languages(db_of(ctx)?, &ctx.tenant.account_id, &active).await?;
    let cal_zone = calendar_zone(cal, &row.time_zone);
    let name = str_of(cal, "name").unwrap_or("");
    let mut told = Told::default();
    let opened = match (origin, &ctx.tenant.sub_account_id) {
        (Some(origin), Some(sub)) if !booking_id.is_empty() => Some(format!("{origin}/s/{sub}/calendars/appointments/{booking_id}")),
        _ => None,
    };
    for (address, normalized) in to.iter().zip(&addresses) {
        let (mut show_name, mut show_email, mut show_place) = (true, true, true);
        let staff_user = users.iter().any(|u| u.string("email") == *normalized && u.bool("active") == Some(true));
        for user in users.iter().filter(|u| u.string("email") == *normalized && (u.bool("active") == Some(true) || !staff_user)) {
            if user.bool("active") != Some(true) {
                (show_name, show_email, show_place) = (false, false, false);
                break;
            }
            let (name, email, place) = staff_fields(ctx, &user.string("id"), row).await?;
            show_name &= name;
            show_email &= email;
            show_place &= place;
        }
        let reader = users.iter().filter(|u| u.string("email") == *normalized && u.bool("active") == Some(true)).map(|u| u.string("id")).collect::<Vec<_>>();
        let values = values.in_zone(reader.iter().find_map(|id| own_zones.get(id)).unwrap_or(&cal_zone)).in_language(reader.iter().find_map(|id| own_languages.get(id)));
        let when = values.when(values.at);
        let when = match place.filter(|_| show_place || str_of(&row.location, "kind") != Some("customer")) {
            Some(place) if !place.is_empty() => values.say("server.staff.whenAt", &[("when", &when), ("place", place)]),
            _ => when,
        };
        let who = if show_name { values.first_name.as_str() } else { "" };
        let (subject, named, nameless) = match (what, class.is_some()) {
            ("booked", _) => ("server.staff.bookedSubject", "server.staff.booked", "server.staff.bookedNoName"),
            ("fewer", _) => ("server.staff.fewerSubject", "server.staff.fewer", "server.staff.fewerNoName"),
            ("moved", true) => ("server.staff.classHandedSubject", "server.staff.classHanded", "server.staff.classHanded"),
            ("moved", false) => ("server.staff.movedSubject", "server.staff.moved", "server.staff.movedNoName"),
            (_, true) => ("server.booking.cancelledSubject", "server.staff.classCancelled", "server.staff.classCancelled"),
            (_, false) => ("server.staff.cancelledSubject", "server.staff.cancelled", "server.staff.cancelledNoName"),
        };
        let people = class.unwrap_or(0).to_string();
        let body = with_booking_links(origin, &values.say(if who.is_empty() { nameless } else { named }, &[("who", who), ("name", name), ("when", &when), ("with", &values.with), ("count", &people)]));
        let notice = match &booker {
            Some(booker) if show_email => json!({ "replyTo": booker }),
            _ => json!({}),
        };
        let (text_body, html_body, system) = match opened.as_deref().filter(|_| staff_user && what != "cancelled" && class.is_none()) {
            Some(url) => {
                let open = values.say("server.staff.open", &[]);
                (
                    format!("{body}\n\n{}", labelled(values.language(), &open, url)),
                    format!("{}\n{}", email_html(&body, None), madops_base::shared::email_layout::email_action_html(&open, url)),
                    json!({ "lang": values.language(), "action": { "label": open, "url": url } }),
                )
            }
            None => (body.clone(), email_html(&body, None), json!({ "lang": values.language() })),
        };
        let result = ctx
            .tools()
            .call_with(
                "email.send",
                json!({ "to": address, "subject": values.say(subject, &[("name", name)]), "html": html_body, "text": text_body, "purpose": PURPOSE, "system": system, "notice": notice }),
                NestedCallOptions { key: Some(format!("staff-{key}-{address}")), ..Default::default() },
            )
            .await?;
        match result.into_result() {
            Ok(_) => told.sent += 1,
            Err(error) if error.sent_already => {}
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

fn with_place(body: String, row: &BookingRow, values: &Vals) -> String {
    let theirs = str_of(&row.location, "kind") == Some("customer") && str_of(&row.location, "address").is_none_or(|a| trim(a).is_empty());
    match values.location.as_str() {
        link if link.starts_with("https://") => with_join_link(body, link, values.language()),
        "" => body,
        _ if theirs => body,
        place => format!("{body}\n{place}"),
    }
}

async fn email_guests(ctx: &Ctx, row: &BookingRow, what: &str, cal: &Value, values: &Vals, key: &str) -> Result<Told, Error> {
    let guests = list_of(Some(&row.guests));
    if guests.is_empty() {
        return Ok(Told::default());
    }
    let named = guest_host(row, &values.first_name);
    let when = values.in_zone(&calendar_zone(cal, &row.time_zone)).when(values.at);
    let (subject, hosted, no_host) = match what {
        "booked" => ("server.guest.bookedSubject", "server.guest.booked", "server.guest.bookedNoHost"),
        "moved" => ("server.guest.movedSubject", "server.guest.moved", "server.guest.movedNoHost"),
        _ => ("server.guest.cancelledSubject", "server.guest.cancelled", "server.guest.cancelledNoHost"),
    };
    let name = str_of(cal, "name").unwrap_or("");
    let mut told = Told::default();
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let own = standard_values(db, &place, "contact", std::slice::from_ref(&row.contact_id), &["email".to_owned()], false).await?;
    let mut seen: Vec<String> = Vec::new();
    if let Some(own) = values.reach.on("email").0.or_else(|| own.get(&row.contact_id).and_then(|v| v.get("email")).and_then(Value::as_str)) {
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
        let invited = values.say(if named.is_empty() { no_host } else { hosted }, &[("host", &named), ("name", name), ("when", &when)]);
        let body = if what == "booked" { with_place(invited, row, values) } else { invited };
        let result = ctx
            .tools()
            .call_with(
                "email.send",
                json!({ "to": address, "subject": values.say(subject, &[("name", name)]), "html": email_html(&body, None), "text": body, "purpose": PURPOSE, "system": { "lang": values.language() } }),
                NestedCallOptions { key: Some(format!("guest-{key}-{address}")), ..Default::default() },
            )
            .await?;
        match result.into_result() {
            Ok(_) => told.sent += 1,
            Err(error) if error.sent_already => {}
            Err(error) => told.refused.push(format!("{address}: {}", error.message)),
        }
    }
    Ok(told)
}

#[allow(clippy::too_many_arguments)]
async fn send_notices(ctx: &Ctx, origin: Option<&str>, row: &BookingRow, notices: &[Notice], language: &str, manage_path: Option<&str>, told: Option<Value>, once: bool) -> Result<Told, Error> {
    let manage_url = match (origin, manage_path) {
        (Some(_), Some(path)) if !path.is_empty() => Some(with_booking_links(origin, path)),
        _ => None,
    };
    let mut asks: Vec<(String, Value)> = Vec::new();
    for m in notices {
        let said = |words: &str| with_booking_links(origin, &if m.channel == "sms" { sms_said(words) } else { words.to_owned() });
        let body = in_one_part(&m.channel, said(&m.body), m.unnamed.as_deref().map(said));
        let email = m.channel == "email";
        let mut input = Map::new();
        input.insert("contactId".into(), json!(row.contact_id));
        input.insert("channel".into(), json!(m.channel));
        if let Some(account) = m.channel_account_id.as_deref().filter(|a| !a.is_empty()) {
            input.insert("channelAccountId".into(), json!(account));
        }
        if let (true, Some(from)) = (email, m.from.as_deref().filter(|f| !f.is_empty())) {
            input.insert("from".into(), json!(from));
        }
        if let Some(to) = &m.to {
            input.insert("to".into(), json!(to));
        }
        let mut system = json!({ "lang": language });
        if email {
            input.insert("subject".into(), json!(m.subject));
            input.insert("html".into(), json!(email_html(&body, manage_url.as_deref())));
            if let Some(url) = manage_url.as_deref().filter(|url| body.contains(url)) {
                system["action"] = json!({ "label": words(language, "server.booking.manageAction", &[]), "url": url });
            }
        }
        input.insert("system".into(), system);
        input.insert("body".into(), json!(body));
        input.extend(template_of(&m.template, |words| with_booking_links(origin, words)));
        input.insert("purpose".into(), json!(PURPOSE));
        if let Some(told) = &told {
            input.insert("stillDue".into(), json!({ "tool": NOTICE_DUE, "input": told }));
        }
        asks.push((m.key.clone(), Value::Object(input)));
    }
    let told = send_asks(ctx, asks, once).await?;
    for m in notices.iter().filter(|m| told.went.contains(&m.key)) {
        went_without(ctx, row, &m.without);
    }
    Ok(told)
}

pub fn went_without(ctx: &Ctx, row: &BookingRow, without: &[String]) {
    for field in without {
        let mut item = without_item("A Calendar's messages", field, false);
        if field.starts_with("contact.") && contact_merge_field(field).is_none_or(|known| known.key != "firstName") {
            item["detail"] = json!(format!("A Calendar's messages know the Contact's first name only: the sentence with {{{{{field}}}}} was left out. A Workflow that starts at the appointment can say it."));
        }
        item["key"] = json!(format!("calendar-without:{}:{field}", row.calendar_id));
        item["kind"] = json!("calendar-message-without");
        item["about"] = json!({ "kind": "calendar", "id": row.calendar_id });
        item["fix"] = json!({ "label": "Open the Calendar", "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), &format!("calendars/settings/{}", row.calendar_id)) });
        item["right"] = json!({ "module": "calendars", "action": "manage-settings" });
        raise(ctx, "calendars.message.went-without", &row.id, json!({ "bookingId": row.id, "attention": item }));
    }
}

pub async fn send_asks(ctx: &Ctx, asks: Vec<(String, Value)>, once: bool) -> Result<Told, Error> {
    let mut out = Told::default();
    for (key, ask) in asks {
        let channel = str_of(&ask, "channel").unwrap_or("").to_owned();
        let result = ctx.tools().call_with("conversations.send", ask, NestedCallOptions { key: Some(key.clone()), ..Default::default() }).await?;
        match result.into_result() {
            Ok(message) if once && matches!(str_of(&message, "status"), Some("blocked" | "failed")) => out.refused.push(format!("{channel}: {}", str_of(&message, "statusDetail").unwrap_or("not sent"))),
            Ok(message) => {
                out.sent += 1;
                if !matches!(str_of(&message, "status"), Some("blocked" | "failed")) {
                    out.went.push(key);
                }
            }
            Err(error) if error.sent_already => out.sent += usize::from(once),
            Err(error) if error.code == ErrorCode::OperationInProgress => return Err(pass_on(error)),
            Err(error) => out.refused.push(format!("{channel}: {}", error.message)),
        }
        if once && out.sent > 0 {
            out.refused.clear();
            break;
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
    let locale = place_locale(db, place).await?;
    let cal = calendar_said(db, place, row, locale.as_deref()).await?;
    let messages = list_of(cal.data.get("followUp").and_then(|f| f.get("messages")));
    if messages.is_empty() {
        return nothing("The Calendar sends no follow-up.");
    }
    let first_name = first_name_of(ctx, row).await?;
    let contact_zone = row_zone_for_contact(db, place, row, &cal.data, now).await?;
    let reach = LinkReach::of(db, place, row).await?;
    let mut sent = 0;
    let mut refused: Vec<String> = Vec::new();
    for (n, occurrence) in &showed {
        let values = Vals {
            first_name: first_name.clone(),
            at: occurrence.start,
            home: home_zone(row, &cal.data),
            time_zone: contact_zone.clone(),
            calendar: str_of(&cal.data, "name").unwrap_or("").to_owned(),
            location: location_words(&row.location, language_of(locale.as_deref())),
            rest: None,
            pay: None,
            with: with_names(db, place, row, occurrence.start).await?.unwrap_or_default(),
            business: business_words(ctx, &cal.data).await?,
            resource: given_out(db, place, &cal.data, row).await?,
            link: page_link(cal.slug.as_deref().unwrap_or("")),
            manage_link: manage_link(&row.id, row.public_token.as_deref()),
            reach: reach.clone(),
            locale: locale.clone(),
        };
        let told = send_notices(ctx, origin, row, &own_messages(&messages, &values, &format!("follow-up-{}", str_of(n, "id").unwrap_or(""))), values.language(), None, None, false).await?;
        sent += told.sent;
        refused.extend(told.refused);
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
    if kind != BOOKING_CANCELLED && booking_trashed(db, place, &booking_id).await? {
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
    if [BOOKING_CANCELLED, BOOKING_RESCHEDULED, BOOKING_HANDED_OVER, BOOKING_STATUS_CHANGED, PLACES_GIVEN_BACK].contains(&kind) {
        if let Some(row) = row.as_ref().filter(|r| !r.notices.is_null()) {
            let origin = booking_origin(ctx).await?;
            return tell_changes(ctx, origin.as_deref(), db, place, row).await;
        }
    }
    if [BOOKING_STATUS_CHANGED, BOOKING_HANDED_OVER, PLACES_GIVEN_BACK].contains(&kind) {
        return nothing("This change sends nothing.");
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
    if !cancelled && !rescheduled && list_of(Some(&row.notices)).iter().any(|n| str_of(n, "kind") == Some("booked") && str_of(n, "status") != Some("dropped")) {
        if list_of(Some(&row.notices)).iter().any(|n| n["quiet"] == true && n["kind"] == "booked" && n["status"] == "queued") {
            let origin = booking_origin(ctx).await?;
            return tell_changes(ctx, origin.as_deref(), db, place, &row).await;
        }
        return nothing("It was given to someone else since, whose own confirmation says it.");
    }
    let locale = place_locale(db, place).await?;
    let cal = calendar_said(db, place, &row, locale.as_deref()).await?;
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
    let visit = if booking && row.visit_id.as_deref() == Some(row.id.as_str()) { visit_of(db, place, &row.id, language_of(locale.as_deref())).await? } else { Vec::new() };
    let has_confirmations = |cal: &Value| !list_of(cal.get("confirmations")).is_empty();
    let confirmer = if has_confirmations(&cal.data) { None } else { visit.iter().find(|v| has_confirmations(&v.cal.data)) };
    let words = confirmer.map_or(&cal.data, |c| &c.cal.data);
    if !has_confirmations(words) && !own_truthy && extra.is_empty() {
        return nothing(if cancelled { "The Calendar sends no confirmation, so no cancellation notice." } else { "The Calendar sends no confirmation." });
    }
    let link_of = confirmer.map_or(&row.id, |c| &c.booking_id);
    if booking && !sibling && !matches!(kind, CONFIRM_AGAIN | LINK_MADE) && link_coming(db, place, link_of).await? {
        confirm_after(db, &row.id, link_of, LINK_WAIT_MS).await?;
        return nothing("Its video link is being made; it is confirmed with it.");
    }
    let first_name = first_name_of(ctx, &row).await?;
    let pay = if booking { pay_said(db, place, &row, locale.as_deref(), ctx.now()).await? } else { None };
    let contact_zone = row_zone_for_contact(db, place, &row, &cal.data, ctx.now()).await?;
    let values = Vals {
        first_name: first_name.clone(),
        at: row.start_at,
        home: home_zone(&row, &cal.data),
        time_zone: contact_zone.clone(),
        calendar: str_of(&cal.data, "name").unwrap_or("").to_owned(),
        location: location_words(&row.location, language_of(locale.as_deref())),
        rest: if booking { rest_said(db, place, &row, pay.is_some(), locale.as_deref(), (&contact_zone, home_zone(&row, &cal.data).as_deref()), ctx.now()).await? } else { None },
        pay,
        with: with_names(db, place, &row, row.start_at).await?.unwrap_or_default(),
        business: business_words(ctx, &cal.data).await?,
        resource: given_out(db, place, &cal.data, &row).await?,
        link: page_link(cal.slug.as_deref().unwrap_or("")),
        manage_link: manage_link(&row.id, row.public_token.as_deref()),
        reach: LinkReach::of(db, place, &row).await?,
        locale,
    };
    let confirmed = match confirmer {
        None => values.clone(),
        Some(c) => Vals { at: c.at, calendar: c.name.clone(), location: c.location.clone(), link: page_link(c.cal.slug.as_deref().unwrap_or("")), ..values.clone() },
    };
    let ends = row.series_end_at.unwrap_or(row.end_at);
    if booking && !sibling && has_confirmations(words) && confirmed.location == values.say("server.booking.videoCall", &[]) {
        if ends > ctx.now() {
            tell_link(db, place, &row.id, link_of, ends).await?;
        }
        if kind == LINK_MADE {
            return nothing("No video link was made for it.");
        }
    }
    let notices = if kind == LINK_MADE {
        link_notice(words, &confirmed)
    } else if cancelled {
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
    let truth = Value::Object(truth);
    let changed_at = [Some(row.created_at), row.cancelled_at, ctx.tenant.caused_at.as_deref().and_then(ms)].into_iter().flatten().max().unwrap_or(ctx.now());
    let due = kind != LINK_MADE && still_news(overtaken(&row, &truth, ctx.now())?, changed_at, ctx.now());
    let quiet = sibling || (!has_confirmations(words) && !own_truthy);
    let twin = cancelled && twin_stands(db, place, &row).await?;
    let told = if quiet || twin { Told::default() } else { send_notices(ctx, origin, &row, &notices, values.language(), if cancelled { None } else { Some(&values.manage_link) }, Some(truth), false).await? };
    let staff_key = if rescheduled {
        event_id.to_owned()
    } else if kind == PAYMENT_PAID || kind == CONFIRM_AGAIN {
        BOOKING_CREATED.to_owned()
    } else {
        kind.to_owned()
    };
    let staff = if due { email_staff(ctx, origin, &extra, what, None, &cal.data, &values, &staff_key, str_of(&row.location, "address"), &row).await? } else { Told::default() };
    let guests = if quiet || !due { Told::default() } else { email_guests(ctx, &row, what, &cal.data, &values, if rescheduled { event_id } else { what }).await? };
    let sent = told.sent + staff.sent + guests.sent;
    let mut refused: Vec<String> = told.refused;
    refused.extend(staff.refused);
    refused.extend(guests.refused);
    if sent == 0 {
        return nothing(&if twin { "The same appointment still stands under another booking.".to_owned() } else if refused.is_empty() { "Nothing was sent.".to_owned() } else { refused.join(" ") });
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
    let locale = place_locale(db, place).await?;
    let cal = calendar_said(db, place, &row, locale.as_deref()).await?;
    let messages = list_of(cal.data.get("followUp").and_then(|f| f.get("messages")));
    if messages.is_empty() {
        return nothing("The Calendar sends no follow-up.");
    }
    let values = Vals {
        first_name: first_name_of(ctx, &row).await?,
        at: row.start_at,
        home: home_zone(&row, &cal.data),
        time_zone: row_zone_for_contact(db, place, &row, &cal.data, ctx.now()).await?,
        calendar: str_of(&cal.data, "name").unwrap_or("").to_owned(),
        location: location_words(&row.location, language_of(locale.as_deref())),
        rest: None,
        pay: None,
        with: with_names(db, place, &row, row.start_at).await?.unwrap_or_default(),
        business: business_words(ctx, &cal.data).await?,
        resource: given_out(db, place, &cal.data, &row).await?,
        link: page_link(cal.slug.as_deref().unwrap_or("")),
        manage_link: visit_manage_link(db, place, &row).await?,
        reach: LinkReach::of(db, place, &row).await?,
        locale,
    };
    let origin = booking_origin(ctx).await?;
    let told = send_notices(ctx, origin.as_deref(), &row, &own_messages(&messages, &values, "follow-up"), values.language(), None, None, false).await?;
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
    if str_of(&input, "kind") != Some("cancelled") && booking_trashed(db, &place, booking_id).await? {
        return Ok(json!({ "due": false, "reason": "the appointment went to the trash with its Contact since it was written" }));
    }
    let reason = overtaken(&row, &input, ctx.now())?;
    Ok(json!({ "due": reason.is_none(), "reason": reason }))
}

const TIME_PASSED: &str = "the appointment's time has passed";

fn masked(address: &str) -> String {
    match address.rfind('@') {
        Some(at) => format!("{}•••{}", address.chars().take(1).collect::<String>(), &address[at..]),
        None => {
            let digits: Vec<char> = address.chars().filter(char::is_ascii_digit).collect();
            format!("•••• {}", digits[digits.len().saturating_sub(4)..].iter().collect::<String>())
        }
    }
}

struct Hears {
    name: Option<String>,
    telling: Vec<(String, Option<String>)>,
    why: Option<String>,
    sends: bool,
    workflows: bool,
    worded: Vec<String>,
}

async fn hears(ctx: &Ctx, change: &str, calendar_id: &str, contact_id: Option<&str>, start: Option<&str>, booking: Option<&BookingRow>) -> Result<Hears, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let cal = get_object(db, &place, kinds::CALENDAR, calendar_id, Find { lock: false, trash: true }).await?;
    let (own, event) = match change {
        "fewer" => ("confirmations", ""),
        "moved" => ("rescheduleMessages", "appointment.rescheduled"),
        "cancelled" => ("cancellationMessages", "appointment.cancelled"),
        _ => ("confirmations", "appointment.booked"),
    };
    let messages = Some(&cal.data[own]).filter(|own| truthy(Some(own))).unwrap_or(&cal.data["confirmations"]);
    let mut channels: Vec<String> = Vec::new();
    let mut worded: Vec<String> = Vec::new();
    for (channel, m) in list_of(Some(messages)).iter().filter_map(|m| Some((str_of(m, "channel")?, m))) {
        if str_of(m, "templateId").is_none() {
            worded.push(channel.to_owned());
        }
        if !channels.iter().any(|c| c == channel) {
            channels.push(channel.to_owned());
        }
    }
    let mut workflows = false;
    for used in [event.to_owned(), format!("{event}:{}", cal.id)].into_iter().filter(|_| !event.is_empty()) {
        let found = ctx.tools().call("workflows.usage.find", json!({ "kind": "messages", "ref": used })).await?.into_result()?;
        workflows |= found["uses"].as_array().is_some_and(|uses| !uses.is_empty());
    }
    let contact = match contact_id {
        None => None,
        Some(id) => ctx.tools().call("contacts.get", json!({ "id": id })).await?.data().cloned(),
    };
    let name = contact.as_ref().map(|c| ["firstName", "lastName"].iter().filter_map(|k| str_of(c, k)).map(trim).filter(|n| !n.is_empty()).collect::<Vec<_>>().join(" ")).filter(|n| !n.is_empty());
    let passed = start.and_then(ms).is_some_and(|start| start <= ctx.now());
    let mut out = Hears { name, telling: Vec::new(), why: None, sends: false, workflows, worded };
    if channels.is_empty() {
        out.why = Some("This Calendar sends no message about it.".to_owned());
        return Ok(out);
    }
    if passed {
        out.why = Some("That time has passed, so this Calendar sends no message about it.".to_owned());
        return Ok(out);
    }
    out.sends = true;
    if let Some(row) = booking.filter(|_| change == "cancelled")
        && twin_stands(db, &place, row).await?
    {
        out.why = Some("The same appointment still stands under another booking, so this Calendar sends no message about it.".to_owned());
        return Ok(out);
    }
    let reach = match booking {
        None => None,
        Some(row) => Some(LinkReach::of(db, &place, row).await?),
    };
    let hidden = hidden_addresses(&ctx.visibility.hidden_fields);
    for channel in channels {
        let used = reach.as_ref().and_then(|r| r.on(&channel).0.map(|to| (to, r.on_contact(to))));
        if let Some(id) = contact_id {
            let answer = match used {
                None => ctx.tools().call("consent.check.many", json!({ "contactIds": [id], "channel": channel, "purpose": PURPOSE, "ai": false })).await?.into_result()?["decisions"].get(0).cloned(),
                Some((to, on_contact)) => {
                    let mut asked = json!({ "destination": { if channel == "email" { "email" } else { "phone" }: to }, "channel": channel, "purpose": PURPOSE, "ai": false });
                    if on_contact {
                        asked["contactId"] = json!(id);
                    }
                    Some(ctx.tools().call("consent.check", asked).await?.into_result()?)
                }
            };
            let Some(decision) = &answer else { return Err(not_found().into()) };
            if decision["allowed"] != true {
                out.why = out.why.or_else(|| str_of(decision, "message").map(str::to_owned));
                continue;
            }
        }
        let key = match channel.as_str() {
            "email" => "email",
            "sms" | "mms" | "whatsapp" => "phone",
            _ => "",
        };
        let hides = if key == "email" { hidden.email } else { hidden.phone };
        let to = contact.as_ref().and_then(|c| used.map(|(to, _)| to).filter(|_| !hides).or_else(|| str_of(c, key).filter(|_| used.is_none()))).filter(|to| !to.is_empty()).map(masked);
        out.telling.push((channel, to));
    }
    if !out.telling.is_empty() {
        out.why = None;
    }
    Ok(out)
}

async fn tell_preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let (calendar_id, contact_id) = (str_of(&input, "calendarId").unwrap_or(""), str_of(&input, "contactId"));
    let booking = match str_of(&input, "bookingId") {
        None => None,
        Some(id) => Some(visible_booking(&ctx, db_of(&ctx)?, &place_of(&ctx.tenant)?, id, false).await?.row),
    };
    if let Some(row) = &booking {
        if row.calendar_id != calendar_id {
            return Err(invalid("calendarId", "That appointment is on another Calendar.").into());
        }
        if contact_id.is_some_and(|id| id != row.contact_id) {
            return Err(invalid("contactId", "That appointment is another Contact's.").into());
        }
    }
    let contact_id = booking.as_ref().map(|row| row.contact_id.as_str()).or(contact_id);
    let found = hears(&ctx, str_of(&input, "change").unwrap_or("booked"), calendar_id, contact_id, str_of(&input, "start"), booking.as_ref()).await?;
    let reach = match (&booking, contact_id) {
        (Some(row), _) => Some(LinkReach::of(db_of(&ctx)?, &place_of(&ctx.tenant)?, row).await?),
        (None, Some(id)) => Some(LinkReach::of_waiting(db_of(&ctx)?, &place_of(&ctx.tenant)?, id, false).await?),
        (None, None) => None,
    };
    let telling: Vec<Value> = found.telling.iter().map(|(channel, to)| json!({ "channel": channel, "to": to, "link": found.worded.contains(channel) && reach.as_ref().is_none_or(|r| r.on(channel).1) })).collect();
    Ok(json!({ "telling": telling, "why": found.why, "workflows": found.workflows }))
}

pub async fn told_words(ctx: &Ctx, change: &str, booking: &Value) -> Result<String, Error> {
    let start = str_of(booking, "start").filter(|_| booking["series"].is_null());
    let row = load_booking(db_of(ctx)?, &place_of(&ctx.tenant)?, str_of(booking, "id").unwrap_or("")).await?;
    let found = match hears(ctx, change, str_of(booking, "calendarId").unwrap_or(""), str_of(booking, "contactId"), start, row.as_ref()).await {
        Err(Error::Tool(e)) if e.code == ErrorCode::NotFound => return Ok("As this Calendar is set up. You can't see this Contact, so it isn't listed here.".to_owned()),
        found => found?,
    };
    let name = found.name.unwrap_or_else(|| "the Contact".to_owned());
    let mut ways: Vec<String> = found
        .telling
        .iter()
        .map(|(channel, _)| match channel.as_str() {
            "sms" => format!("text to {name}"),
            "email" => format!("email to {name}"),
            "whatsapp" => format!("WhatsApp message to {name}"),
            other => format!("message to {name} on {other}"),
        })
        .collect();
    if found.sends {
        ways.extend(list_of(booking.get("guests")).iter().filter_map(|g| str_of(g, "email")).map(|to| format!("email to the guest {to}")));
    }
    let mut said = match (ways.is_empty(), found.why) {
        (false, None) => format!("{}.", ways.join(", ")),
        (false, Some(why)) => format!("{}. Not {name}: {why}", ways.join(", ")),
        (true, why) => format!("Nobody: {}", why.unwrap_or_else(|| "nothing goes out.".to_owned())),
    };
    if found.workflows {
        said.push_str(" A workflow that starts on this may write to them too.");
    }
    Ok(said)
}

fn overtaken(row: &BookingRow, input: &Value, now: i64) -> Result<Option<&'static str>, Error> {
    let source = row.occurrence_source();
    let gone = |date: &str| -> Result<bool, Error> { Ok(occurrence_of(&source, Some(date))?.is_none_or(|o| o.cancelled)) };
    let original_date = str_of(input, "originalDate");
    let occurrence = match original_date {
        None => None,
        Some(date) => occurrence_of(&source, Some(date))?,
    };
    let cancelled = row.status == "cancelled" || match original_date {
        Some(date) => gone(date)?,
        None => false,
    };
    let named = str_of(input, "start").map(|s| ms(s).unwrap_or(i64::MIN));
    let at = match named {
        Some(named) => Some(named),
        None => match str_of(input, "until") {
            Some(until) => Some(ms(until).unwrap_or(i64::MIN)),
            None if row.recurrence.is_none() => Some(row.start_at),
            None => row.series_end_at,
        },
    };
    if str_of(input, "kind") == Some("cancelled") {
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
            return Ok(Some("the appointment was booked again since it was written"));
        }
    } else {
        if cancelled {
            return Ok(Some("the appointment was cancelled since it was written"));
        }
        let stands = match &occurrence {
            Some(o) => Some(o.start),
            None if row.recurrence.is_none() => Some(row.start_at),
            None => None,
        };
        if let (Some(named), Some(stands)) = (named, stands) {
            if stands != named {
                return Ok(Some("the appointment was moved again since it was written"));
            }
        }
    }
    Ok(at.is_some_and(|at| at <= now).then_some(TIME_PASSED))
}

fn still_news(overtaken: Option<&str>, changed_at: i64, now: i64) -> bool {
    overtaken.is_none_or(|why| why == TIME_PASSED && now - changed_at < 60 * MINUTE)
}

pub fn tools() -> Vec<Tool> {
    let sent_output = || z::object([("bookingId", id().nullable()), ("sent", z::number().int()), ("skipped", z::string().nullable())]);
    vec![
        Tool {
            input: z::object([
                ("calendarId", id()),
                ("change", z::enumeration(&["booked", "moved", "cancelled"])),
                ("contactId", id().optional().describe("Who it is for; without it, the Channels the Calendar writes on, for someone not saved yet.")),
                ("bookingId", id().optional().describe("The appointment being moved or cancelled: its messages may go to an email or phone given for it, not to the Contact's main one.")),
                ("start", instant().optional().describe("When the appointment is, or would be after a move: nothing is said of a time that has passed.")),
            ]),
            output: z::object([
                ("telling", z::array(z::object([("channel", z::string()), ("to", z::string().nullable()), ("link", z::boolean().describe("Whether links go along, such as the one to pay a deposit: not to an address of theirs nobody confirmed, nor in an approved WhatsApp template."))]))),
                ("why", z::string().nullable()),
                ("workflows", z::boolean()),
            ]),
            handler: handler(tell_preview),
            ..defs::calendars_bookings_tell_preview()
        },
        Tool { input: event_job_input(), output: sent_output(), handler: handler(send), ..defs::calendars_confirmations_send() },
        Tool { input: event_job_input(), output: sent_output(), handler: handler(follow_up), ..defs::calendars_follow_ups_send() },
        Tool {
            input: z::object([
                ("bookingId", id()),
                ("kind", z::enumeration(&["booked", "moved", "fewer", "cancelled"])),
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
