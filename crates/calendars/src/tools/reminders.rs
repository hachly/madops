// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::attention::fix_page;
use madops_base::collate::locale_compare;
use madops_base::context::{Ctx, NestedCallOptions, kept};
use madops_base::error::{Error, ErrorCode};
use madops_base::event_jobs::event_job_input;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::record::country::place_locale;
use madops_base::record::state::lock_records;
use madops_base::record::{db_of, derived_id, place_of};
use madops_base::shared::phone::contact_zone;
use madops_base::tool::{Tool, handler};
use madops_base::z::{self, bounded_offset_instant};
use serde_json::{Map, Value, json};

use crate::availability::{OccurrenceRead, occurrence_of, occurrences_between};
use crate::booking::{BOOKING_KIND, BookingRow, Versioned, booking_trashed, email_html, keep_row_events, load_booking, log_booking, reminder_run, save_reminders, take_under_contact, visible_booking, with_booking_links};
use crate::defs;
use crate::schemas::{id, local_date};
use crate::store::{Find, get_object, kinds};
use crate::time::{MINUTE, date_tile, days_between, local_of, spoken_for};

fn place_line(location: &Value) -> Option<String> {
    match str_of(location, "kind") {
        Some("address") => str_of(location, "address").map(str::trim).filter(|a| !a.is_empty()).map(str::to_owned),
        Some("video") => Some("Video call".to_owned()),
        Some("phone") => Some("Phone call".to_owned()),
        _ => None,
    }
}

async fn staff_names(db: &madops_base::db::Db, user_ids: &[String]) -> Result<Option<String>, Error> {
    if user_ids.is_empty() {
        return Ok(None);
    }
    let found = db
        .query(
            "SELECT name FROM users WHERE account_id = tenancy.account_id() AND id::text = ANY($1::text[]) AND coalesce(trim(name), '') <> '' ORDER BY array_position($1::text[], id::text)",
            &[madops_base::db::Param::array(user_ids)],
        )
        .await?;
    let names: Vec<String> = found.iter().filter_map(|r| r.str("name")).collect();
    Ok((!names.is_empty()).then(|| names.join(", ")))
}

static MANAGE_URL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r#"https?://[^\s"'<>]+/book/manage/[^\s"'<>)]+"#).expect("manage link pattern"));
use crate::tools::bookings::raise;
use crate::tools::common::{booking_origin, pass_on, str_of};

const PURPOSE: &str = "informational:bookings";
const DUE_TOOL: &str = "calendars.reminders.due";
const MISSED: &str = "Dropped: its Sub-account was in the trash or paused when it was due to go.";
const GRACE_MS: i64 = 1_000;
const OUTCOMES: [&str; 2] = ["showed", "no-show"];

struct Recipient {
    first_name: String,
    zone: Option<String>,
}

async fn recipient_now(ctx: &Ctx, contact_id: &str) -> Result<Recipient, Error> {
    let read = ctx.tools().call("contacts.get", json!({ "id": contact_id })).await?;
    let Some(contact) = read.data() else { return Ok(Recipient { first_name: String::new(), zone: None }) };
    Ok(Recipient {
        first_name: str_of(contact, "firstName").unwrap_or("").to_owned(),
        zone: contact_zone(str_of(contact, "timeZone"), str_of(contact, "phone"), ctx.now()),
    })
}

async fn reminder_template(ctx: &Ctx, channel_account_id: Option<&Value>) -> Result<Option<Value>, Error> {
    let mut input = Map::new();
    if let Some(account) = channel_account_id {
        input.insert("channelAccountId".into(), account.clone());
    }
    input.insert("status".into(), json!(["approved"]));
    let read = ctx.tools().call("whatsapp-templates.list", Value::Object(input)).await?;
    let Some(data) = read.data() else { return Ok(None) };
    let mut usable: Vec<Value> = data
        .get("templates")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|t| str_of(t, "status") == Some("approved") && str_of(t, "category") != Some("marketing"))
        .cloned()
        .collect();
    usable.sort_by(|a, b| locale_compare(str_of(a, "name").unwrap_or(""), str_of(b, "name").unwrap_or("")));
    let named = |word: &str| usable.iter().find(|t| str_of(t, "name").unwrap_or("").to_lowercase().contains(word)).cloned();
    Ok(named("remind").or_else(|| named("booking")).or_else(|| named("appointment")).or_else(|| usable.first().cloned()))
}

fn variables_of(template: &Value, first_name: &str, start: &str, text: &str) -> Value {
    let fill = [first_name, start];
    let mut out = Map::new();
    for (i, v) in template.get("variables").and_then(Value::as_array).into_iter().flatten().enumerate() {
        out.insert(str_of(v, "name").unwrap_or("").to_owned(), json!(fill.get(i).copied().unwrap_or(text)));
    }
    Value::Object(out)
}

fn at_start(row: &BookingRow, start: i64) -> Result<Option<OccurrenceRead>, Error> {
    Ok(occurrences_between(&row.occurrence_source(), start, start + 1)?.into_iter().find(|o| !o.cancelled && o.start == start))
}

fn with(r: &Value, fields: &[(&str, Value)]) -> Value {
    let mut map = r.as_object().cloned().unwrap_or_default();
    for (key, value) in fields {
        map.insert((*key).to_owned(), value.clone());
    }
    Value::Object(map)
}

fn answer(booking_id: Option<&str>, sent: i64, moved: i64, dropped: i64, skipped: Option<String>) -> Value {
    json!({ "bookingId": booking_id, "sent": sent, "moved": moved, "dropped": dropped, "skipped": skipped })
}

fn blocked_reminder(ctx: &Ctx, row: &BookingRow, channel: &str, reason: Option<&str>, detail: &str, raised: &mut HashSet<String>) {
    // These blocks already raise their own actionable item in messaging or the Wallet.
    if matches!(reason, Some("texting-held" | "account-failing" | "wallet-empty" | "spending-cap")) {
        return;
    }
    let cause = reason.map(str::to_owned).unwrap_or_else(|| derived_id(&[detail]));
    let key = format!("calendar-reminder:{channel}:{cause}");
    if !raised.insert(key.clone()) {
        return;
    }
    let channel_name = match channel {
        "sms" => "SMS",
        "whatsapp" => "WhatsApp",
        _ => "email",
    };
    let explanation = match reason {
        Some("no-account") => format!("This Sub-account has no {channel_name} account to send from"),
        Some("consent") => "The Contact's consent does not allow this reminder".to_owned(),
        Some("to") => format!("Check whether the Contact can be reached by {channel_name}"),
        Some("from") => "Check the Sub-account's sending address".to_owned(),
        _ => "The Appointment's History says why".to_owned(),
    };
    let (label, page) = if reason == Some("no-account") {
        ("Open Channels", "settings/channels".to_owned())
    } else {
        ("Open the Appointment", format!("calendars/appointments/{}", row.id))
    };
    let data = json!({
        "bookingId": row.id,
        "attention": {
            "key": key,
            "kind": "calendar-reminder-blocked",
            "title": format!("An appointment reminder was blocked on {channel_name}"),
            "detail": explanation,
            "about": { "kind": BOOKING_KIND, "id": row.id },
            "fix": { "label": label, "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), &page) },
            "right": { "module": "calendars", "action": "manage-settings" },
        },
    });
    raise(ctx, "calendars.reminder.blocked", &row.id, data);
}

async fn send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let booking_id = if str_of(&input, "recordKind") == Some(BOOKING_KIND) { str_of(&input, "recordId").map(str::to_owned) } else { None };
    let nothing = |skipped: &str| Ok(kept(&ctx, answer(booking_id.as_deref(), 0, 0, 0, Some(skipped.to_owned()))));
    let Some(booking_id) = booking_id.clone() else { return nothing("The event names no booking.") };
    if load_booking(db, &place, &booking_id).await?.is_some() {
        take_under_contact(db, &place, &booking_id, false).await?;
    }
    let version = lock_records(db, &place, std::slice::from_ref(&booking_id)).await?.get(&booking_id).copied();
    let row = load_booking(db, &place, &booking_id).await?;
    let (Some(row), Some(version)) = (row, version) else { return nothing("The booking is gone.") };
    if booking_trashed(db, &place, &booking_id).await? {
        return nothing("The booking is in the trash with its Contact; its reminders wait for it to come back.");
    }
    if row.erased_at.is_some() {
        return nothing("The booking's Contact was erased.");
    }
    let now = ctx.now();
    let reminders: Vec<Value> = row.reminders.as_array().cloned().unwrap_or_default();
    let is_due = |r: &Value| str_of(r, "status") == Some("queued") && str_of(r, "runsAt").is_some_and(|at| date_parse(at).is_some_and(|at| at <= now + GRACE_MS));
    let due_count = reminders.iter().filter(|r| is_due(r)).count();
    let why = if row.status == "cancelled" {
        Some("The booking is cancelled.")
    } else if row.status == "held" {
        Some("The booking is held until it is paid.")
    } else if due_count == 0 {
        Some("No reminder is due.")
    } else {
        None
    };
    if let Some(why) = why {
        keep_row_events(db, &row, now).await?;
        return nothing(why);
    }
    let cal = get_object(db, &place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let who = recipient_now(&ctx, &row.contact_id).await?;
    let zone = who.zone.clone().unwrap_or_else(|| row.time_zone.clone());
    let missed = input.get("missed") == Some(&Value::Bool(true));
    let window = cal.data.get("reminderWindow").cloned().unwrap_or(Value::Null);
    let name = str_of(&cal.data, "name").unwrap_or("").to_owned();
    let (mut sent, mut moved, mut dropped) = (0, 0, 0);
    let mut notes: Vec<String> = Vec::new();
    let mut raised = HashSet::new();
    let mut after: Vec<Value> = Vec::new();
    let mut origin: Option<Option<String>> = None;
    for r in &reminders {
        if !is_due(r) {
            after.push(r.clone());
            continue;
        }
        if missed {
            dropped += 1;
            after.push(with(r, &[("status", json!("dropped")), ("runsAt", Value::Null), ("detail", json!(MISSED))]));
            continue;
        }
        let offset = r.get("offsetMinutes").and_then(Value::as_f64).unwrap_or(f64::NAN);
        let start = (date_parse(str_of(r, "dueAt").unwrap_or("")).map_or(f64::NAN, |d| d as f64) + offset * MINUTE as f64) as i64;
        if start <= now {
            dropped += 1;
            after.push(with(r, &[("status", json!("dropped")), ("runsAt", Value::Null), ("detail", json!("Dropped: the booking had started before it could go."))]));
            continue;
        }
        let run = reminder_run(&window, &zone, now, start);
        let Some(runs) = run.runs else {
            dropped += 1;
            after.push(with(r, &[("status", json!("dropped")), ("runsAt", Value::Null), ("detail", json!(run.detail))]));
            continue;
        };
        if runs > now + GRACE_MS {
            moved += 1;
            after.push(with(r, &[("runsAt", json!(iso_ms(runs))), ("detail", json!(run.detail))]));
            continue;
        }
        if origin.is_none() {
            origin = Some(booking_origin(&ctx).await?);
        }
        let text = with_booking_links(origin.clone().flatten().as_deref(), str_of(r, "text").unwrap_or(""));
        let channel = str_of(r, "channel").unwrap_or("").to_owned();
        let rules = cal.data.get("reminders").and_then(Value::as_array).cloned().unwrap_or_default();
        let rule = rules.iter().find(|x| x.get("minutesBefore").and_then(Value::as_f64) == Some(offset) && str_of(x, "channel") == Some(channel.as_str()));
        let rule_account = rule.and_then(|x| x.get("channelAccountId"));
        let email = channel == "email";
        let template = if channel == "whatsapp" { reminder_template(&ctx, rule_account).await? } else { None };
        let reading = str_of(r, "timeZone").filter(|z| !z.is_empty()).unwrap_or(&row.time_zone);
        let start_words = match &template {
            None => String::new(),
            Some(_) => spoken_for(start, reading, false, place_locale(db, &place).await?.as_deref()),
        };
        let account = template.as_ref().and_then(|t| t.get("channelAccountId")).or(rule_account).cloned();
        let mut send_input = Map::new();
        send_input.insert("contactId".into(), json!(row.contact_id));
        send_input.insert("channel".into(), json!(channel));
        if let Some(account) = account {
            send_input.insert("channelAccountId".into(), account);
        }
        if email {
            let locale = place_locale(db, &place).await?;
            let when = spoken_for(start, reading, false, locale.as_deref());
            send_input.insert("subject".into(), json!(format!("Reminder: {name}, {when}")));
            let manage = MANAGE_URL.find(&text).map(|found| found.as_str().to_owned());
            send_input.insert("html".into(), json!(email_html(&text, None)));
            let tile = date_tile(start, start + (row.end_at - row.start_at), reading, locale.as_deref());
            let english = locale.as_deref().is_none_or(|l| l == "en" || l.starts_with("en-"));
            let heading = match days_between(&local_of(now, reading).date, &local_of(start, reading).date) {
                _ if !english => name.clone(),
                0 => "See you today".to_owned(),
                1 => "See you tomorrow".to_owned(),
                _ => format!("See you on {}", tile.long_weekday),
            };
            let staff = staff_names(db, &row.user_ids).await?;
            let lines: Vec<String> = [Some(tile.hours.clone()), staff.map(|names| format!("With {names}")), place_line(&row.location)].into_iter().flatten().collect();
            let mut system = json!({
                "heading": heading,
                "card": [{ "kind": "ticket", "weekday": tile.weekday, "day": tile.day, "month": tile.month, "title": if english { name.clone() } else { String::new() }, "lines": lines }],
            });
            if let Some(url) = manage {
                system["action"] = json!({ "label": "Change or cancel", "url": url, "quiet": true });
            }
            send_input.insert("system".into(), system);
        }
        if let Some(template) = &template {
            send_input.insert("templateId".into(), template.get("id").cloned().unwrap_or(Value::Null));
            send_input.insert("variables".into(), variables_of(template, &who.first_name, &start_words, &text));
        }
        send_input.insert("body".into(), json!(text));
        send_input.insert("purpose".into(), json!(PURPOSE));
        let mut still = Map::new();
        still.insert("bookingId".into(), json!(row.id));
        if let Some(date) = at_start(&row, start)?.and_then(|o| o.original_date) {
            still.insert("originalDate".into(), json!(date));
        }
        still.insert("start".into(), json!(iso_ms(start)));
        send_input.insert("stillDue".into(), json!({ "tool": DUE_TOOL, "input": Value::Object(still) }));
        let key = format!("reminder-{}", str_of(r, "id").unwrap_or(""));
        let result = ctx.tools().call_with("conversations.send", Value::Object(send_input), NestedCallOptions { key: Some(key), ..Default::default() }).await?;
        let (reason, detail) = match result.into_result() {
            Ok(message) if matches!(str_of(&message, "status"), Some("blocked" | "failed")) => (
                str_of(&message, "statusReason").map(str::to_owned),
                str_of(&message, "statusDetail").unwrap_or("The message could not be sent.").to_owned(),
            ),
            Ok(_) => {
                sent += 1;
                after.push(with(r, &[("status", json!("sent")), ("detail", Value::Null)]));
                if !email {
                    raise(&ctx, "calendars.reminder.sent", &row.id, json!({ "bookingId": row.id, "attentionResolved": format!("calendar-reminder:{channel}:no-account") }));
                }
                continue;
            }
            Err(error) if error.code == ErrorCode::Forbidden && error.message.starts_with("Sent already") => {
                after.push(with(r, &[("status", json!("sent")), ("detail", Value::Null)]));
                continue;
            }
            Err(error) if error.code == ErrorCode::OperationInProgress => return Err(pass_on(error)),
            Err(error) => {
                let reason = match error.fields.as_deref().and_then(|fields| fields.first()).map(|f| f.path.as_str()) {
                    Some("channelAccountId") if error.setup == Some(true) => Some("no-account".to_owned()),
                    Some(field @ ("to" | "from")) => Some(field.to_owned()),
                    _ => None,
                };
                (reason, error.message)
            }
        };
        blocked_reminder(&ctx, &row, &channel, reason.as_deref(), &detail, &mut raised);
        notes.push(format!("{channel}: {detail}"));
        after.push(with(r, &[("status", json!("blocked")), ("detail", json!(detail))]));
    }
    let saved = save_reminders(db, &place, &row, &after).await?;
    keep_row_events(db, &saved.row, now).await?;
    log_booking(&ctx, Some(&Versioned { row, version }), &saved)?;
    Ok(answer(Some(&booking_id), sent, moved, dropped, if notes.is_empty() { None } else { Some(notes.join(" ")) }))
}

async fn due(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let booking_id = str_of(&input, "bookingId").unwrap_or("");
    let row = visible_booking(&ctx, db, &place, booking_id, false).await?.row;
    if row.status == "cancelled" {
        return Ok(json!({ "due": false, "reason": "the booking was cancelled before it went" }));
    }
    if booking_trashed(db, &place, booking_id).await? {
        return Ok(json!({ "due": false, "reason": "the booking went to the trash with its Contact before it went" }));
    }
    let start = date_parse(str_of(&input, "start").unwrap_or("")).unwrap_or(i64::MIN);
    let found = match str_of(&input, "originalDate") {
        None => at_start(&row, start)?,
        Some(date) => occurrence_of(&row.occurrence_source(), Some(date))?,
    };
    let found = match found {
        Some(o) if !o.cancelled && o.start == start => o,
        other => {
            let reason = if other.is_some_and(|o| o.cancelled) { "the appointment was cancelled before it went" } else { "the booking was moved before it went" };
            return Ok(json!({ "due": false, "reason": reason }));
        }
    };
    if OUTCOMES.contains(&found.status.as_str()) {
        return Ok(json!({ "due": false, "reason": format!("the appointment was marked {} before it went", found.status) }));
    }
    if start <= ctx.now() {
        return Ok(json!({ "due": false, "reason": "the appointment had started before it went" }));
    }
    Ok(json!({ "due": true, "reason": null }))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            input: event_job_input(),
            output: z::object([("bookingId", id().nullable()), ("sent", z::number().int()), ("moved", z::number().int()), ("dropped", z::number().int()), ("skipped", z::string().nullable())]),
            handler: handler(send),
            ..defs::calendars_reminders_send()
        },
        Tool {
            input: z::object([("bookingId", id()), ("originalDate", local_date().optional()), ("start", bounded_offset_instant())]),
            output: z::object([("due", z::boolean()), ("reason", z::string().nullable())]),
            handler: handler(due),
            ..defs::calendars_reminders_due()
        },
    ]
}
