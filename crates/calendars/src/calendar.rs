// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::record::country::chosen_language;
use madops_base::record::{Place, invalid, require_staff, slug as slug_from, text};
use madops_base::shared::FRAME_GROWS;
use madops_base::shared::form_fields::pattern_problem;
use madops_base::shared::words::{labelled, language_of, ready_said, words};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::availability::{follows_business, opens_on_closed_days, pool_of};
use crate::store::{Obj, kinds};
use crate::tools::bookings::strings_of;

const CONFIRMATION: &str = "You are booked for {{booking.calendar}} at {{business.name}} on {{booking.start}}.\nWith {{booking.with}}\n{{booking.resource}}\n{{booking.location}}\nChange or cancel: {{booking.manageLink}}";

const STANDARD: [(&str, &str); 5] = [
    ("You are booked for {{booking.calendar}} on {{booking.start}}.\n{{booking.location}}\nChange or cancel: {{booking.manageLink}}", CONFIRMATION),
    (
        "You're booked for {{booking.start}}.\n{{booking.location}}\nTo change or cancel: {{booking.manageLink}}",
        "You're booked at {{business.name}} for {{booking.start}}.\n{{booking.location}}\nTo change or cancel: {{booking.manageLink}}",
    ),
    (
        "A reminder of your appointment on {{booking.start}}.\n{{booking.location}}\nTo change it: {{booking.manageLink}}",
        "A reminder of your appointment at {{business.name}} on {{booking.start}}.\n{{booking.location}}\nTo change it: {{booking.manageLink}}",
    ),
    ("Your appointment for {{booking.calendar}} on {{booking.start}} is cancelled.", "Your appointment for {{booking.calendar}} at {{business.name}} on {{booking.start}} is cancelled."),
    (
        "Your appointment for {{booking.calendar}} has moved to {{booking.start}}. To change it: {{booking.manageLink}}",
        "Your appointment for {{booking.calendar}} at {{business.name}} has moved to {{booking.start}}. To change it: {{booking.manageLink}}",
    ),
];

pub fn default_confirmation() -> Value {
    json!({ "channel": "email", "subject": "Booked: {{booking.calendar}}", "body": CONFIRMATION })
}

pub fn with_current_words(cal: &mut Value) {
    for key in ["confirmations", "reminders", "cancellationMessages", "rescheduleMessages"] {
        for message in cal.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten() {
            if let Some((_, now)) = STANDARD.iter().find(|(before, _)| message.get("body").and_then(Value::as_str) == Some(before)) {
                message["body"] = json!(now);
            }
        }
    }
}

pub async fn ready_for_customers(db: &Db, place: &Place, cal: &mut Value) -> Result<(), Error> {
    let Some(chosen) = chosen_language(db, place).await? else { return Ok(()) };
    for list in ["/confirmations", "/reminders", "/cancellationMessages", "/rescheduleMessages", "/followUp/messages"] {
        let Some(messages) = cal.pointer_mut(list).and_then(Value::as_array_mut) else { continue };
        for i in 0..messages.len() {
            let Some(ours) = messages[i]["body"].as_str().and_then(|saved| ready_said("calendars.", saved, language_of(Some(&chosen)))) else { continue };
            let mut said = messages[i].clone();
            said["body"] = json!(ours);
            if !messages.contains(&said) {
                messages[i] = said;
            }
        }
    }
    Ok(())
}

pub fn unnamed(words: &str) -> Option<&'static str> {
    STANDARD.iter().find(|(_, now)| *now == words).map(|(before, _)| *before)
}

pub fn default_said(field: &str, saved: &str, language: &str) -> Option<String> {
    let short = field == "body" && unnamed(CONFIRMATION) == Some(saved);
    if !short && default_confirmation()[field] != saved {
        return None;
    }
    let name = ("name", "{{booking.calendar}}");
    Some(match field {
        "subject" => words(language, "server.booking.defaultSubject", &[name]),
        _ => {
            let key = if short { "server.booking.defaultBody" } else { "server.booking.defaultBodyAt" };
            let (business, with, resource) = (("business", "{{business.name}}"), ("with", "{{booking.with}}"), ("resource", "{{booking.resource}}"));
            let body = words(language, key, &[name, ("when", "{{booking.start}}"), ("place", "{{booking.location}}"), business, with, resource]);
            format!("{body}\n{}", labelled(language, &words(language, "server.booking.manageAction", &[]), "{{booking.manageLink}}"))
        }
    })
}

pub fn defaults(name: &str, time_zone: &str) -> Value {
    json!({
        "name": name,
        "timeZone": time_zone,
        "preset": null,
        "durationMinutes": 30,
        "durations": [],
        "slotIntervalMinutes": 30,
        "seats": 1,
        "assignment": { "mode": "one", "userIds": [], "bookerPicks": false },
        "resources": null,
        "hours": null,
        "bufferBeforeMinutes": 0,
        "bufferAfterMinutes": 0,
        "noticeMinutes": 0,
        "windowDays": 60,
        "payment": null,
        "rental": null,
        "locations": [],
        "selfServiceUntilHours": null,
        "fixedTimeZone": false,
        "form": { "fields": [], "consent": null },
        "active": true,
        "bindings": [],
        "published": true,
        "confirmations": [default_confirmation()],
        "notifyStaff": true,
        "reminders": [],
        "reminderWindow": null,
    })
}

fn preset_options(preset: &str, current: &Map<String, Value>) -> Vec<(&'static str, Value)> {
    let seats = current.get("seats").and_then(Value::as_f64).unwrap_or(1.0);
    match preset {
        "class" => vec![("seats", if seats > 1.0 { current["seats"].clone() } else { json!(10) })],
        "round-robin" => {
            let mut assignment = current.get("assignment").cloned().unwrap_or_else(|| json!({}));
            if let Value::Object(a) = &mut assignment {
                a.insert("mode".into(), json!("round-robin"));
            }
            vec![("assignment", assignment)]
        }
        "rental" => vec![("durationMinutes", json!(60)), ("slotIntervalMinutes", json!(60))],
        "table" => vec![("seats", if seats > 1.0 { current["seats"].clone() } else { json!(4) }), ("durationMinutes", json!(90))],
        _ => vec![],
    }
}

fn unique_strings(list: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for v in list {
        if !out.contains(v) {
            out.push(v.clone());
        }
    }
    out
}

pub async fn apply_options(db: &Db, place: &Place, current: &Value, input: &Value) -> Result<Value, Error> {
    let cur = current.as_object().cloned().unwrap_or_default();
    let mut next = cur.clone();
    let given = |key: &str| input.get(key).filter(|_| input.as_object().is_some_and(|o| o.contains_key(key)));
    if let Some(preset) = given("preset") {
        if Some(preset) != cur.get("preset") {
            if let Some(p) = preset.as_str() {
                for (k, v) in preset_options(p, &next) {
                    next.insert(k.into(), v);
                }
            }
            next.insert("preset".into(), preset.clone());
        }
    }
    for key in ["name", "timeZone", "durationMinutes"] {
        if let Some(v) = given(key) {
            next.insert(key.into(), v.clone());
        }
    }
    let follows = given("followsBusiness").and_then(Value::as_bool).or_else(|| given("timeZone").map(|_| false));
    if let Some(follows) = follows.filter(|f| *f != follows_business(current)) {
        next.insert("followsBusiness".into(), json!(follows));
    }
    if let Some(duration) = given("durationMinutes") {
        if given("slotIntervalMinutes").is_none() && cur.get("slotIntervalMinutes") == cur.get("durationMinutes") {
            next.insert("slotIntervalMinutes".into(), duration.clone());
        }
    }
    for key in ["durations", "slotIntervalMinutes", "seats"] {
        if let Some(v) = given(key) {
            next.insert(key.into(), v.clone());
        }
    }
    if let Some(a) = given("assignment") {
        let ids = a.get("userIds").and_then(Value::as_array).map(|l| unique_strings(l)).unwrap_or_default();
        next.insert("assignment".into(), json!({ "mode": a.get("mode"), "userIds": ids, "bookerPicks": a.get("bookerPicks") }));
    }
    if let Some(tell) = given("tellUserIds").and_then(Value::as_array) {
        next.insert("tellUserIds".into(), Value::Array(unique_strings(tell)));
    }
    for key in ["resources", "hours", "bufferBeforeMinutes", "bufferAfterMinutes", "noticeMinutes", "windowDays", "payment"] {
        if let Some(v) = given(key) {
            next.insert(key.into(), v.clone());
        }
    }
    if let Some(rental) = given("rental") {
        let value = if rental.is_null() {
            Value::Null
        } else {
            let current_add_ons = cur.get("rental").and_then(|r| r.get("addOns")).and_then(Value::as_array).cloned().unwrap_or_default();
            let add_ons: Vec<Value> = rental
                .get("addOns")
                .and_then(Value::as_array)
                .map(|l| {
                    l.iter()
                        .map(|a| {
                            let id = a
                                .get("id")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                                .or_else(|| current_add_ons.iter().find(|o| o.get("name") == a.get("name")).and_then(|o| o.get("id")).and_then(Value::as_str).map(str::to_owned))
                                .unwrap_or_else(new_id);
                            json!({ "id": id, "name": a.get("name"), "price": a.get("price"), "extraMinutes": a.get("extraMinutes") })
                        })
                        .collect()
                })
                .unwrap_or_default();
            json!({ "perHour": rental.get("perHour"), "perDay": rental.get("perDay"), "addOns": add_ons })
        };
        next.insert("rental".into(), value);
    }
    for key in ["locations", "selfServiceUntilHours", "fixedTimeZone", "form", "active", "published", "outsideTitle", "maxPerDay", "opensOnClosedDays"] {
        if let Some(v) = given(key) {
            next.insert(key.into(), v.clone());
        }
    }
    if let Some(v) = given("allowGuests") {
        if Some(v) != Some(cur.get("allowGuests").unwrap_or(&Value::Bool(true))) {
            next.insert("allowGuests".into(), v.clone());
        }
    }
    if let Some(v) = given("redirectUrl") {
        if Some(v) != Some(cur.get("redirectUrl").unwrap_or(&Value::Null)) {
            next.insert("redirectUrl".into(), v.clone());
        }
    }
    for key in ["description", "color"] {
        if let Some(v) = given(key) {
            let kept = if v.is_null() || v.as_str() == Some("") { Value::Null } else { v.clone() };
            next.insert(key.into(), kept);
        }
    }
    let next = Value::Object(next);
    check(db, place, current, &next).await?;
    Ok(next)
}

async fn check(db: &Db, place: &Place, current: &Value, data: &Value) -> Result<(), Error> {
    let had = pool_of(current).user_ids;
    for (i, user) in pool_of(data).user_ids.iter().enumerate().filter(|(_, user)| !had.contains(user)) {
        require_staff(db, place, user, &format!("assignment.userIds.{i}")).await?;
    }
    let (told, tell) = (strings_of(current.get("tellUserIds")), strings_of(data.get("tellUserIds")));
    for (i, user) in tell.iter().enumerate().filter(|(_, user)| !told.contains(user)) {
        require_staff(db, place, user, &format!("tellUserIds.{i}")).await?;
    }
    if let Some(resources) = data.get("resources").filter(|r| !r.is_null()) {
        let ids = resources.get("resourceIds").and_then(Value::as_array).cloned().unwrap_or_default();
        for (i, id) in ids.iter().enumerate() {
            let found = db
                .query(
                    "SELECT 1 FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND kind = $3 AND id = $4 AND deleted_at IS NULL",
                    &[text(&place.sub_account_id), text(&place.account_id), text(kinds::RESOURCE), text(id.as_str().unwrap_or(""))],
                )
                .await?;
            if found.is_empty() {
                return Err(invalid(format!("resources.resourceIds.{i}"), "No such Resource in this Sub-account.").into());
            }
        }
    }
    if let Some(payment) = data.get("payment").filter(|p| !p.is_null()) {
        let deposit = payment.get("deposit").filter(|d| !d.is_null());
        let price = payment.get("price").filter(|d| !d.is_null());
        if let (Some(deposit), Some(price)) = (deposit, price) {
            if deposit.get("currency") != price.get("currency") {
                return Err(invalid("payment.deposit", "The deposit must be in the same currency as the price.").into());
            }
        }
    }
    if let Some(rental) = data.get("rental").filter(|r| !r.is_null()) {
        let hour_currency = rental.get("perHour").and_then(|p| p.get("currency")).and_then(Value::as_str).unwrap_or("");
        if let Some(per_day) = rental.get("perDay").filter(|p| !p.is_null()) {
            if per_day.get("currency").and_then(Value::as_str) != Some(hour_currency) {
                return Err(invalid("rental.perDay", "The day price must be in the same currency as the hour price.").into());
            }
        }
        check_add_on_currency(rental.get("addOns").and_then(Value::as_array).map_or(&[], Vec::as_slice), hour_currency, "rental.addOns")?;
    }
    let locations = data.get("locations").and_then(Value::as_array).cloned().unwrap_or_default();
    for (i, location) in locations.iter().enumerate() {
        if location.get("kind").and_then(Value::as_str) == Some("address") && madops_base::shared::js::trim(location.get("address").and_then(Value::as_str).unwrap_or("")).is_empty() {
            return Err(invalid(format!("locations.{i}.address"), "Give the address people meet at.").into());
        }
    }
    check_form(data.get("form").unwrap_or(&Value::Null))?;
    Ok(())
}

pub fn check_add_on_currency(add_ons: &[Value], currency: &str, path: &str) -> Result<(), Error> {
    for (i, a) in add_ons.iter().enumerate() {
        if a.get("price").and_then(|p| p.get("currency")).and_then(Value::as_str) != Some(currency) {
            return Err(invalid(format!("{path}.{i}.price"), format!("Each add-on must be in the same currency as the price it adds to ({currency}).")).into());
        }
    }
    Ok(())
}

pub fn check_form(form: &Value) -> Result<(), Error> {
    let mut keys: Vec<String> = Vec::new();
    let fields = form.get("fields").and_then(Value::as_array).cloned().unwrap_or_default();
    for (i, field) in fields.iter().enumerate() {
        let key = madops_base::z::value_string(field.get("key").unwrap_or(&Value::Null));
        if keys.contains(&key) {
            return Err(invalid(format!("form.fields.{i}.key"), format!("The form already has a field with the key {key}.")).into());
        }
        keys.push(key);
        if let Some(pattern) = field.get("pattern").and_then(Value::as_str) {
            if let Some(problem) = pattern_problem(pattern) {
                return Err(invalid(format!("form.fields.{i}.pattern"), problem).into());
            }
        }
    }
    Ok(())
}

fn or_null(v: Option<&Value>) -> Value {
    v.cloned().unwrap_or(Value::Null)
}

pub fn message_out(c: &Value) -> Value {
    json!({
        "channel": or_null(c.get("channel")),
        "channelAccountId": or_null(c.get("channelAccountId")),
        "from": or_null(c.get("from")),
        "subject": or_null(c.get("subject")),
        "body": or_null(c.get("body")),
        "templateId": or_null(c.get("templateId")),
        "variables": c.get("variables").cloned().unwrap_or_else(|| json!({})),
    })
}

fn messages_out(v: Option<&Value>) -> Value {
    match v.and_then(Value::as_array) {
        Some(list) => Value::Array(list.iter().map(message_out).collect()),
        None => Value::Null,
    }
}

pub fn calendar_out(obj: &Obj) -> Value {
    let d = &obj.data;
    let g = |k: &str| or_null(d.get(k));
    let follow_up = match d.get("followUp").filter(|f| !f.is_null()) {
        Some(f) => json!({ "minutesAfter": or_null(f.get("minutesAfter")), "messages": messages_out(f.get("messages")).as_array().cloned().unwrap_or_default() }),
        None => Value::Null,
    };
    let confirmations: Vec<Value> = d.get("confirmations").and_then(Value::as_array).map(|l| l.iter().map(message_out).collect()).unwrap_or_default();
    let reminders: Vec<Value> = d
        .get("reminders")
        .and_then(Value::as_array)
        .map(|l| {
            l.iter()
                .map(|r| {
                    let mut out = message_out(r);
                    out["minutesBefore"] = or_null(r.get("minutesBefore"));
                    out["confirm"] = json!(r.get("confirm") == Some(&Value::Bool(true)));
                    out
                })
                .collect()
        })
        .unwrap_or_default();
    json!({
        "id": obj.id,
        "name": g("name"),
        "link": page_link(obj.slug.as_deref().unwrap_or("")),
        "timeZone": g("timeZone"),
        "followsBusiness": follows_business(d),
        "opensOnClosedDays": opens_on_closed_days(d),
        "preset": g("preset"),
        "durationMinutes": g("durationMinutes"),
        "durations": durations_of(d),
        "slotIntervalMinutes": g("slotIntervalMinutes"),
        "seats": g("seats"),
        "assignment": g("assignment"),
        "resources": g("resources"),
        "hours": g("hours"),
        "bufferBeforeMinutes": g("bufferBeforeMinutes"),
        "bufferAfterMinutes": g("bufferAfterMinutes"),
        "noticeMinutes": g("noticeMinutes"),
        "windowDays": g("windowDays"),
        "payment": g("payment"),
        "rental": g("rental"),
        "locations": g("locations"),
        "selfServiceUntilHours": g("selfServiceUntilHours"),
        "fixedTimeZone": g("fixedTimeZone"),
        "form": g("form"),
        "active": g("active"),
        "bindings": g("bindings"),
        "confirmations": confirmations,
        "notifyStaff": g("notifyStaff"),
        "reminders": reminders,
        "reminderWindow": g("reminderWindow"),
        "cancellationMessages": messages_out(d.get("cancellationMessages")),
        "rescheduleMessages": messages_out(d.get("rescheduleMessages")),
        "followUp": follow_up,
        "outsideTitle": d.get("outsideTitle").cloned().unwrap_or_else(|| json!("calendar")),
        "maxPerDay": g("maxPerDay"),
        "allowGuests": d.get("allowGuests").cloned().unwrap_or(Value::Bool(true)),
        "redirectUrl": g("redirectUrl"),
        "description": g("description"),
        "color": g("color"),
        "published": g("published"),
        "notifyEmails": d.get("notifyEmails").cloned().unwrap_or_else(|| json!([])),
        "tellUserIds": strings_of(d.get("tellUserIds")),
        "visibleTo": g("visibleTo"),
        "product": g("product"),
        "customSlug": g("customSlug"),
        "deletedAt": obj.deleted_at,
    })
}

pub fn durations_of(d: &Value) -> Vec<Value> {
    let mut all: Vec<Value> = vec![or_null(d.get("durationMinutes"))];
    all.extend(d.get("durations").and_then(Value::as_array).cloned().unwrap_or_default());
    unique_strings(&all)
}

pub fn embed_code(url: &str, name: &str) -> String {
    let title = name.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;");
    format!("<iframe src=\"{url}?embed=1\" title=\"{title}\" style=\"width:100%;min-height:640px;border:0\"></iframe><script>{FRAME_GROWS}</script>")
}

pub fn page_link(slug: &str) -> String {
    format!("/book/{slug}")
}

static CUSTOM_SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z0-9][a-z0-9-]{2,60}$").expect("custom slug pattern"));
static PAGE_TOKEN_SHAPE: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z]-[a-z0-9]{8,40}$").expect("page token pattern"));

pub fn custom_slug_problem(slug: &str) -> Option<&'static str> {
    if !CUSTOM_SLUG.is_match(slug) {
        return Some("A custom link is 3 to 61 lower-case letters, digits and dashes, starting with a letter or digit.");
    }
    if slug == "details" || slug == "manage" || is_page_token(slug) {
        return Some("This name is kept for the booking pages themselves. Pick another.");
    }
    None
}

pub fn readable_slug(name: &str) -> Option<String> {
    let slug = slug_from(name);
    let cut = madops_base::shared::js::slice(&slug, 0, Some(60));
    let wanted = cut.trim_end_matches('-').to_owned();
    if custom_slug_problem(&wanted).is_none() { Some(wanted) } else { None }
}

pub fn is_page_token(slug: &str) -> bool {
    PAGE_TOKEN_SHAPE.is_match(slug)
}

pub fn slug_of(link: &str) -> String {
    let path = link.split(['?', '#']).next().unwrap_or("");
    path.split('/').filter(|p| !p.is_empty()).last().unwrap_or("").to_owned()
}
