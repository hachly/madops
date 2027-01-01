// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::attention::fix_page;
use madops_base::context::{Ctx, NestedCallOptions, kept};
use madops_base::error::{Error, ErrorCode};
use madops_base::event_jobs::event_job_input;
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, same_value};
use madops_base::record::country::place_locale;
use madops_base::record::hooks::merged_into;
use madops_base::record::search::says_only;
use madops_base::record::state::lock_records;
use madops_base::db::{Db, Param};
use madops_base::record::{Place, db_of, derived_id, place_of, rows, text};
use madops_base::shared::js;
use madops_base::shared::phone::contact_zone;
use madops_base::shared::wallet_refusal::is_wallet_stop;
use madops_base::shared::words::{joined, labelled, language_of, sms_said, words};
use madops_base::tool::{Tool, handler};
use madops_base::z::{self, bounded_offset_instant};
use serde_json::{Map, Value, json};

use crate::availability::{OccurrenceRead, live, occurrence_of, occurrences_between, occurrences_read};
use crate::booking::{
    BOOKING_KIND, BookingRow, LinkReach, OPPORTUNITY_KIND, RenderValues, Versioned, booked_contacts, booking_trashed, business_words, calendar_zone, email_html, given_out, home_zone, in_one_part, keep_row_events, lacking, load_booking, load_bookings, location_words, log_booking, manage_link, only_the_link, plan_reminders, reminder_run, reminder_start, reminder_with, render,
    row_zone_for_contact, said_name, save_reminders, source_of, take_with, template_of, visible_booking, visit_manage_link, with_booking_links, with_join_link, with_names, with_opportunities, zone_for_contact,
};
use crate::calendar::{page_link, ready_for_customers, unnamed};
use crate::defs;
use crate::schemas::{id, local_date};
use crate::store::{Find, get_object, kinds};
use crate::time::{date_tile, days_between, local_of, locale_in, spoken_for, zone_said};
use crate::tools::bookings::{OUTCOME_STATUSES, confirm_for_contact, raise};
use crate::tools::common::{booking_origin, booking_view, pass_on, str_of};
use crate::tools::confirmations::went_without;

pub fn place_line(location: &Value, language: &str) -> Option<String> {
    let said = if str_of(location, "kind") == Some("video") { words(language, "server.booking.videoCall", &[]) } else { location_words(location, language) };
    (!said.is_empty()).then_some(said)
}

const PURPOSE: &str = "informational:bookings";
const DUE_TOOL: &str = "calendars.reminders.due";
const MISSED: &str = "Dropped: its Sub-account was in the trash or paused when it was due to go.";
const ONLY_LINK: &str = "Dropped: it is only the link to change the booking, and nobody has confirmed that the address on file is the Contact's own.";
const GRACE_MS: i64 = 1_000;

struct Recipient {
    first_name: String,
    zone: Option<String>,
}

async fn recipient_now(ctx: &Ctx, contact_id: &str) -> Result<Recipient, Error> {
    let read = ctx.tools().call("contacts.get", json!({ "id": contact_id })).await?.answered_or(&[ErrorCode::NotFound])?;
    let Some(contact) = &read else { return Ok(Recipient { first_name: String::new(), zone: None }) };
    Ok(Recipient {
        first_name: str_of(contact, "firstName").unwrap_or("").to_owned(),
        zone: contact_zone(str_of(contact, "timeZone"), str_of(contact, "phone"), ctx.now()),
    })
}

async fn beside(db: &Db, place: &Place, row: &BookingRow) -> Result<Vec<String>, Error> {
    if row.recurrence.is_some() || row.visit_id.is_some() {
        return Ok(Vec::new());
    }
    let found = rows(
        db,
        &format!(
            "SELECT id FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND start_at = $4 AND id <> $5 AND recurrence IS NULL AND visit_id IS NULL AND status <> 'held' AND {} ORDER BY id",
            live()
        ),
        &[text(&place.sub_account_id), text(&place.account_id), text(&row.contact_id), text(&iso_ms(row.start_at)), text(&row.id)],
    )
    .await?;
    Ok(found.iter().map(|r| r.string("id")).collect())
}

fn said_together(all: &[(&BookingRow, &str)], first_name: &str, language: &str) -> String {
    let mut calendars: Vec<(&str, Vec<&str>)> = Vec::new();
    for (row, calendar) in all {
        let who = row.booked_for.as_deref().unwrap_or(first_name);
        match calendars.iter_mut().find(|(name, _)| name == calendar) {
            Some((_, people)) if people.contains(&who) => {}
            Some((_, people)) => people.push(who),
            None => calendars.push((calendar, vec![who])),
        }
    }
    let said: Vec<String> = calendars.iter().map(|(name, people)| format!("{name} ({})", people.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(", "))).collect();
    joined(language, &said)
}

fn at_start(row: &BookingRow, start: i64) -> Result<Option<OccurrenceRead>, Error> {
    Ok(occurrences_between(&row.occurrence_source(), start, start + 1)?.into_iter().find(|o| !o.cancelled && o.start == start))
}

fn answer(booking_id: Option<&str>, sent: i64, moved: i64, dropped: i64, skipped: Option<String>) -> Value {
    json!({ "bookingId": booking_id, "sent": sent, "moved": moved, "dropped": dropped, "skipped": skipped })
}

fn blocked_reminder(ctx: &Ctx, row: &BookingRow, channel: &str, reason: Option<&str>, detail: &str, raised: &mut HashSet<String>) {
    if is_wallet_stop(reason) || matches!(reason, Some("texting-held" | "account-failing" | "template")) {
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
    let beside = match load_booking(db, &place, &booking_id).await? {
        Some(row) => beside(db, &place, &row).await?,
        None => Vec::new(),
    };
    if load_booking(db, &place, &booking_id).await?.is_some() {
        take_with(db, &place, &booking_id, false, &beside).await?;
    }
    let versions = lock_records(db, &place, &[std::slice::from_ref(&booking_id), &beside].concat()).await?;
    let version = versions.get(&booking_id).copied();
    let row = load_booking(db, &place, &booking_id).await?;
    let (Some(row), Some(version)) = (row, version) else { return nothing("The booking is gone.") };
    if booking_trashed(db, &place, &booking_id).await? {
        return nothing("The booking is in the trash with its Contact; its reminders wait for it to come back.");
    }
    if row.erased_at.is_some() {
        return nothing("The booking's Contact was erased.");
    }
    let now = ctx.now();
    if row.status == "cancelled" {
        keep_row_events(db, &row, now).await?;
        return nothing("The booking is cancelled.");
    }
    let mut cal = get_object(db, &place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    ready_for_customers(db, &place, &mut cal.data).await?;
    let mut who = recipient_now(&ctx, &row.contact_id).await?;
    if let Some(name) = row.greeted() {
        who.first_name = name.to_owned();
    }
    let zone = who.zone.clone().unwrap_or_else(|| row.time_zone.clone());
    let coming: Vec<i64> = occurrences_read(&row.occurrence_source(), None)?.into_iter().filter(|o| !o.cancelled && o.start > now && !OUTCOME_STATUSES.contains(&o.status.as_str())).map(|o| o.start).collect();
    let planned = plan_reminders(&cal.data, &row.reminder_list(), &coming, &zone, now, "Dropped: its time had passed when the Calendar's reminders changed.");
    let held = row.status == "held";
    let is_due = |r: &Value| !held && str_of(r, "status") == Some("queued") && str_of(r, "runsAt").and_then(date_parse).is_some_and(|at| at <= now + GRACE_MS);
    if !planned.iter().any(|(r, _)| is_due(r)) && same_value(&Value::Array(planned.iter().map(|(r, _)| r.clone()).collect()), &row.reminders) {
        keep_row_events(db, &row, now).await?;
        return nothing(if held { "The booking is held until it is paid." } else { "No reminder is due." });
    }
    let missed = input.get("missed") == Some(&Value::Bool(true));
    let window = cal.data.get("reminderWindow").cloned().unwrap_or(Value::Null);
    let own_name = str_of(&cal.data, "name").unwrap_or("").to_owned();
    let mut others: Vec<(BookingRow, String, Vec<Value>, LinkReach)> = Vec::new();
    for other in load_bookings(db, &place, &beside).await?.into_iter().filter(|o| o.contact_id == row.contact_id && o.start_at == row.start_at && !matches!(o.status.as_str(), "cancelled" | "held")) {
        let theirs = if other.calendar_id == cal.id { cal.clone() } else { get_object(db, &place, kinds::CALENDAR, &other.calendar_id, Find { lock: false, trash: true }).await? };
        let list = other.reminder_list();
        let reach = LinkReach::of(db, &place, &other).await?;
        others.push((other, str_of(&theirs.data, "name").unwrap_or("").to_owned(), list, reach));
    }
    let (mut sent, mut moved, mut dropped) = (0, 0, 0);
    let mut notes: Vec<String> = Vec::new();
    let mut raised = HashSet::new();
    let mut after: Vec<Value> = Vec::new();
    let reach = LinkReach::of(db, &place, &row).await?;
    for (r, rule) in &planned {
        if !is_due(r) {
            after.push(r.clone());
            continue;
        }
        let start = reminder_start(r);
        let run = reminder_run(&window, &zone, now, start);
        let stopped = if missed {
            Some(MISSED.to_owned())
        } else if start <= now {
            Some("Dropped: the booking had started before it could go.".to_owned())
        } else if run.runs.is_none() {
            run.detail.clone()
        } else {
            None
        };
        if let Some(why) = stopped {
            dropped += 1;
            after.push(reminder_with(r, "dropped", None, Some(&why)));
            continue;
        }
        if run.runs.is_some_and(|at| at > now + GRACE_MS) {
            moved += 1;
            after.push(reminder_with(r, "queued", run.runs, run.detail.as_deref()));
            continue;
        }
        let Some(rule) = rule else {
            after.push(r.clone());
            continue;
        };
        let origin = booking_origin(&ctx).await?;
        let reading = row_zone_for_contact(db, &place, &row, &cal.data, now).await?;
        let home = home_zone(&row, &cal.data);
        let locale = place_locale(db, &place).await?;
        let language = language_of(locale.as_deref());
        let ours = locale_in(language, locale.as_deref());
        let channel = str_of(r, "channel").unwrap_or("").to_owned();
        let (to, with_link) = reach.on(&channel);
        let same = |s: &Value| str_of(s, "status") == Some("queued") && reminder_start(s) == start && s["channel"] == r["channel"] && s["offsetMinutes"] == r["offsetMinutes"];
        let together: Vec<usize> = (0..others.len()).filter(|i| others[*i].2.iter().any(same) && others[*i].3.on(&channel) == (to, with_link)).collect();
        let several = !together.is_empty();
        let mut all: Vec<(&BookingRow, &str)> = vec![(&row, &own_name)];
        all.extend(together.iter().map(|i| (&others[*i].0, others[*i].1.as_str())));
        all.sort_by_key(|(b, _)| (b.booked_for.is_some(), b.id.clone()));
        let name = if several { said_together(&all, &who.first_name, language) } else { said_name(&row, &own_name, language) };
        let mut manage = if with_link { visit_manage_link(db, &place, &row).await? } else { String::new() };
        if several && with_link && !rule["templateId"].is_string() {
            manage = all.iter().map(|(b, _)| format!("{}: {}", b.booked_for.as_deref().unwrap_or(&who.first_name), manage_link(&b.id, b.public_token.as_deref()))).collect::<Vec<_>>().join("\n");
        }
        let mut staff_all: Vec<String> = Vec::new();
        for (b, _) in &all {
            staff_all.extend(with_names(db, &place, b, start).await?.filter(|n| !staff_all.contains(n)));
        }
        let staff = (!staff_all.is_empty()).then(|| staff_all.join(", "));
        let business = business_words(&ctx, &cal.data).await?;
        let resource = given_out(db, &place, &cal.data, &row).await?;
        let values = RenderValues {
            first_name: &who.first_name,
            at: start,
            time_zone: &reading,
            home: home.as_deref(),
            calendar: &name,
            location: &location_words(&row.location, language),
            with: staff.as_deref().unwrap_or(""),
            business: &business,
            resource: &resource,
            link: &page_link(cal.slug.as_deref().unwrap_or("")),
            manage_link: Some(&manage),
            with_year: false,
            locale: locale.as_deref(),
        };
        let say = |words: &str| with_booking_links(origin.as_deref(), &render(words, &values));
        let body = str_of(rule, "body").unwrap_or("");
        let said = |words: &str| if channel == "sms" { sms_said(&say(words)) } else { say(words) };
        let mut own = in_one_part(&channel, said(body), unnamed(body).map(said));
        if !with_link && only_the_link(rule, &own) {
            dropped += 1;
            after.push(reminder_with(r, "dropped", None, Some(ONLY_LINK)));
            continue;
        }
        let email = channel == "email";
        let template = template_of(rule, say);
        let own_words = channel == "whatsapp" && template.is_empty();
        let unasked = row.typed_on_page() && !with_link || !email && row.text_to().is_some();
        let asks = !unasked && rule.get("confirm") == Some(&Value::Bool(true)) && at_start(&row, start)?.is_some_and(|o| o.status == "booked");
        if asks && !email && template.is_empty() {
            own = with_ask(own, language);
        }
        if several && template.is_empty() {
            if !own.contains(&name) {
                own = format!("{own}\n\n{}", words(language, "server.booking.visit", &[("services", &name)]));
            }
            if asks && email && !own.contains(&say("{{booking.manageLink}}")) {
                own = format!("{own}\n\n{}", say("{{booking.manageLink}}"));
            }
        }
        let mut text = with_join_link(own.clone(), values.location, language);
        let (button, asked_in) = if asks && !template.is_empty() { reply_button(&ctx, &template).await? } else { (None, None) };
        let mut send_input = template;
        send_input.insert("contactId".into(), json!(row.contact_id));
        send_input.insert("channel".into(), json!(channel));
        if let Some(to) = to {
            send_input.insert("to".into(), json!(to));
        }
        if let Some(account) = rule.get("channelAccountId").filter(|a| a.is_string()) {
            send_input.insert("channelAccountId".into(), account.clone());
        }
        send_input.insert("system".into(), json!({ "lang": language }));
        if email {
            let when = spoken_for(start, &reading, false, ours.as_deref(), home.as_deref());
            send_input.insert("subject".into(), json!(words(language, "server.reminder.subject", &[("name", &name), ("when", &when)])));
            let own_page = Some(say("{{booking.manageLink}}")).filter(|_| !several && !manage.is_empty() && origin.is_some());
            let confirm = own_page.clone().filter(|_| asks);
            let manage_url = own_page.filter(|url| text.contains(url.as_str()));
            let join = str_of(&row.location, "videoUrl").filter(|_| str_of(&row.location, "kind") == Some("video"));
            send_input.insert("html".into(), json!(if confirm.is_some() { email_html(&text, join) } else { email_html(&own, manage_url.as_deref().filter(|_| join.is_some())) }));
            let tile = date_tile(start, start + (row.end_at - row.start_at), &reading, ours.as_deref(), home.as_deref());
            let heading = match days_between(&local_of(now, &reading).date, &local_of(start, &reading).date) {
                0 => words(language, "server.reminder.today", &[]),
                1 => words(language, "server.reminder.tomorrow", &[]),
                _ => words(language, "server.reminder.onDay", &[("weekday", &tile.long_weekday)]),
            };
            let lines: Vec<String> = [Some(tile.hours.clone()), staff.as_ref().map(|names| words(language, "server.reminder.with", &[("names", &names)])), Some(resource.clone()).filter(|r| !r.is_empty()), place_line(&row.location, language)].into_iter().flatten().collect();
            let mut system = json!({
                "lang": language,
                "heading": heading,
                "card": [{ "kind": "ticket", "weekday": tile.weekday, "day": tile.day, "month": tile.month, "title": name, "lines": lines }],
            });
            if let Some(url) = confirm {
                if !text.contains(&url) {
                    text = format!("{text}\n\n{}", labelled(language, &words(language, "server.reminder.confirm", &[]), &url));
                }
                system["action"] = json!({ "label": words(language, "server.reminder.confirm", &[]), "url": url });
            } else if let Some(url) = join {
                system["action"] = json!({ "label": words(language, "server.booking.joinAction", &[]), "url": url });
            } else if let Some(url) = manage_url {
                system["action"] = json!({ "label": words(language, "server.booking.manageAction", &[]), "url": url, "quiet": true });
            }
            send_input.insert("system".into(), system);
        }
        send_input.insert("body".into(), json!(text));
        send_input.insert("purpose".into(), json!(PURPOSE));
        let mut still = Map::new();
        still.insert("bookingId".into(), json!(row.id));
        still.insert("contactId".into(), json!(row.contact_id));
        if let Some(date) = at_start(&row, start)?.and_then(|o| o.original_date) {
            still.insert("originalDate".into(), json!(date));
        }
        still.insert("start".into(), json!(iso_ms(start)));
        if several {
            still.insert("also".into(), json!(together.iter().map(|i| &others[*i].0.id).collect::<Vec<_>>()));
        }
        send_input.insert("stillDue".into(), json!({ "tool": DUE_TOOL, "input": Value::Object(still) }));
        let key = format!("reminder-{}", str_of(r, "id").unwrap_or(""));
        let result = ctx.tools().call_with("conversations.send", Value::Object(send_input), NestedCallOptions { key: Some(key), ..Default::default() }).await?;
        let mut mark = |done: Value| {
            for i in &together {
                for s in others[*i].2.iter_mut().filter(|s| same(s)) {
                    let mut theirs = reminder_with(s, str_of(&done, "status").unwrap_or(""), str_of(s, "runsAt").and_then(date_parse), str_of(&done, "detail"));
                    for key in ["messageId", "asks"] {
                        if let Some(value) = done.get(key) {
                            theirs[key] = value.clone();
                        }
                    }
                    *s = theirs;
                }
            }
            after.push(done);
        };
        let (reason, detail) = match result.into_result() {
            Ok(message) if matches!(str_of(&message, "status"), Some("blocked" | "failed")) => (
                str_of(&message, "statusReason").map(str::to_owned),
                str_of(&message, "statusDetail").unwrap_or("The message could not be sent.").to_owned(),
            ),
            Ok(message) => {
                sent += 1;
                went_without(&ctx, &row, &lacking(rule, &values));
                let mut done = reminder_with(r, "sent", str_of(r, "runsAt").and_then(date_parse), None);
                if asks {
                    done["messageId"] = message.get("id").cloned().unwrap_or(Value::Null);
                    done["asks"] = if email { json!([]) } else { json!(ASKED.iter().map(|w| (*w).to_owned()).chain([words(asked_in.unwrap_or(language), "server.reminder.yes", &[])]).chain(button.as_deref().map(answer_key)).collect::<Vec<_>>()) };
                }
                mark(done);
                if !email {
                    raise(&ctx, "calendars.reminder.sent", &row.id, json!({ "bookingId": row.id, "attentionResolved": format!("calendar-reminder:{channel}:no-account") }));
                }
                continue;
            }
            Err(error) if error.sent_already => {
                mark(reminder_with(r, "sent", str_of(r, "runsAt").and_then(date_parse), None));
                continue;
            }
            Err(error) if error.code == ErrorCode::OperationInProgress => return Err(pass_on(error)),
            Err(error) => {
                let reason = match error.fields.as_deref().and_then(|fields| fields.first()).map(|f| f.path.as_str()) {
                    Some("channelAccountId") if error.setup == Some(true) => Some("no-account".to_owned()),
                    Some("channelAccountId") if own_words => Some("template".to_owned()),
                    Some("templateId") => Some("template".to_owned()),
                    Some(field @ ("to" | "from")) => Some(field.to_owned()),
                    _ => None,
                };
                (reason, error.message)
            }
        };
        blocked_reminder(&ctx, &row, &channel, reason.as_deref(), &detail, &mut raised);
        notes.push(format!("{channel}: {detail}"));
        mark(reminder_with(r, "blocked", str_of(r, "runsAt").and_then(date_parse), Some(&detail)));
    }
    let saved = save_reminders(db, &place, &row, &after).await?;
    keep_row_events(db, &saved.row, now).await?;
    log_booking(&ctx, Some(&Versioned { row, version }), &saved)?;
    for (other, _, list, _) in others {
        if !same_value(&Value::Array(list.clone()), &other.reminders) {
            let saved = save_reminders(db, &place, &other, &list).await?;
            keep_row_events(db, &saved.row, now).await?;
            log_booking(&ctx, Some(&Versioned { version: versions.get(&other.id).copied().unwrap_or(1), row: other }), &saved)?;
        }
    }
    Ok(answer(Some(&booking_id), sent, moved, dropped, if notes.is_empty() { None } else { Some(notes.join(" ")) }))
}

const ASKED: [&str; 3] = ["c", "с", "yes"];

fn answer_key(reply: &str) -> String {
    js::to_lower(js::trim(reply)).trim_matches(|c: char| !c.is_alphanumeric()).to_owned()
}

fn with_ask(own: String, language: &str) -> String {
    let ask = words(language, "server.reminder.ask", &[]);
    if js::to_lower(&own).contains("reply c ") || own.contains(&ask) { own } else { format!("{own}\n{ask}") }
}

async fn reply_button(ctx: &Ctx, template: &Map<String, Value>) -> Result<(Option<String>, Option<&'static str>), Error> {
    let listed = ctx.tools().call("whatsapp-templates.list", json!({})).await?.answered()?;
    let templates = listed.as_ref().and_then(|d| d.get("templates")).and_then(Value::as_array).cloned().unwrap_or_default();
    let ours = templates.iter().find(|t| t.get("id") == template.get("templateId"));
    let buttons = ours.and_then(|t| t.get("buttons")).and_then(Value::as_array).cloned().unwrap_or_default();
    let button = buttons.iter().find(|b| str_of(b, "kind") == Some("reply")).and_then(|b| str_of(b, "text")).map(str::to_owned);
    Ok((button, ours.and_then(|t| str_of(t, "language")).map(|language| language_of(Some(language)))))
}

pub fn asked_to_confirm(row: &BookingRow, start: i64) -> bool {
    row.reminder_list().iter().any(|r| r.get("asks").is_some() && reminder_start(r) == start)
}

async fn answered(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let message_ids: Vec<String> = input.get("messageIds").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    let reply = str_of(&input, "reply").unwrap_or("");
    let found = db
        .query(
            "SELECT id FROM bookings WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND erased_at IS NULL
               AND EXISTS (SELECT 1 FROM jsonb_array_elements(reminders) r WHERE r->>'messageId' = ANY($4)) ORDER BY id",
            &[text(&place.sub_account_id), text(&place.account_id), text(str_of(&input, "contactId").unwrap_or("")), Param::array(&message_ids)],
        )
        .await?;
    let nothing = || Ok(kept(&ctx, json!({ "bookingId": null })));
    let mut rows = Vec::new();
    for id in found.iter().map(|r| r.string("id")) {
        rows.extend(load_booking(db, &place, &id).await?);
    }
    let asked_in = |row: &BookingRow, message_id: &str| row.reminder_list().into_iter().find(|r| str_of(r, "messageId") == Some(message_id) && r.get("asks").and_then(Value::as_array).is_some_and(|words| !words.is_empty()));
    let Some(question) = message_ids.iter().find(|id| rows.iter().any(|row| asked_in(row, id).is_some())) else { return nothing() };
    let mut confirmed: Option<String> = None;
    for row in rows.iter().filter(|row| ["booked", "confirmed"].contains(&row.status.as_str())) {
        let asked = asked_in(row, question);
        let Some(asked) = asked.filter(|r| r.get("asks").and_then(Value::as_array).is_some_and(|words| words.iter().filter_map(Value::as_str).any(|word| says_only(reply, word)))) else { continue };
        let start = reminder_start(&asked);
        let Some(on) = at_start(row, start)?.filter(|o| start > ctx.now() && ["booked", "confirmed"].contains(&o.status.as_str())) else { continue };
        if booking_trashed(db, &place, &row.id).await? {
            continue;
        }
        confirm_for_contact(&ctx, db, &place, &row.id, on.original_date.as_deref()).await?;
        confirmed.get_or_insert(row.id.clone());
    }
    if ctx.activity.recorded() { Ok(json!({ "bookingId": confirmed })) } else { nothing() }
}

async fn due(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let mut answer = due_one(&input, &ctx, str_of(&input, "bookingId").unwrap_or("")).await?;
    for id in input["also"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if answer["due"] == false {
            answer = due_one(&input, &ctx, id).await?;
        }
    }
    Ok(answer)
}

async fn due_one(input: &Value, ctx: &Ctx, booking_id: &str) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = visible_booking(ctx, db, &place, booking_id, false).await?.row;
    if row.status == "cancelled" {
        return Ok(json!({ "due": false, "reason": "the booking was cancelled before it went" }));
    }
    if let Some(told) = str_of(input, "contactId").filter(|told| *told != row.contact_id)
        && !merged_into(db, &place, &row.contact_id).await?.iter().any(|gone| gone == told)
    {
        return Ok(json!({ "due": false, "reason": "the appointment was given to another Contact before it went" }));
    }
    if booking_trashed(db, &place, booking_id).await? {
        return Ok(json!({ "due": false, "reason": "the booking went to the trash with its Contact before it went" }));
    }
    let start = date_parse(str_of(input, "start").unwrap_or("")).unwrap_or(i64::MIN);
    let found = match str_of(input, "originalDate") {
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
    if OUTCOME_STATUSES.contains(&found.status.as_str()) {
        return Ok(json!({ "due": false, "reason": format!("the appointment was marked {} before it went", found.status) }));
    }
    if start <= ctx.now() {
        return Ok(json!({ "due": false, "reason": "the appointment had started before it went" }));
    }
    Ok(json!({ "due": true, "reason": null }))
}

async fn opportunity_holder(db: &Db, place: &Place, row: &BookingRow) -> Result<Option<String>, Error> {
    let found = rows(
        db,
        "SELECT b.id FROM bookings b
      WHERE b.sub_account_id = $1 AND b.account_id = $2 AND (b.id = $3 OR (b.visit_id = $4 AND b.contact_id = $5))
        AND EXISTS (SELECT 1 FROM record_links l JOIN records o ON o.sub_account_id = l.sub_account_id AND o.account_id = l.account_id AND o.id = CASE WHEN l.from_id = b.id THEN l.to_id ELSE l.from_id END
          WHERE l.sub_account_id = $1 AND l.account_id = $2 AND l.deleted_at IS NULL AND (l.from_id = b.id OR l.to_id = b.id) AND o.kind = $6)
      ORDER BY b.id <> $3, b.id LIMIT 1",
        &[text(&place.sub_account_id), text(&place.account_id), text(&row.id), Param::from(row.visit_id.clone()), text(&row.contact_id), text(OPPORTUNITY_KIND)],
    )
    .await?;
    Ok(found.first().map(|r| r.string("id")))
}

async fn said(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let times = input.get("times").and_then(Value::as_array);
    let clocks = |zone: &str, home: Option<&str>| -> Vec<Value> {
        times.into_iter().flatten().filter_map(|at| date_parse(at.as_str()?)).map(|at| json!({ "at": iso_ms(at), "zone": zone, "name": zone_said(at, zone, home) })).collect()
    };
    if let (None, Some(calendar_id)) = (str_of(&input, "bookingId"), str_of(&input, "calendarId")) {
        let cal = get_object(db, &place, kinds::CALENDAR, calendar_id, Find { lock: false, trash: true }).await?;
        return Ok(json!({ "clocks": clocks(&calendar_zone(&cal.data, "UTC"), None), "with": null, "location": null, "manageLink": null, "opportunityId": null, "opportunityGone": false, "theirs": true }));
    }
    let row = visible_booking(&ctx, db, &place, str_of(&input, "bookingId").unwrap_or(""), false).await?.row;
    let start = str_of(&input, "start").and_then(date_parse).unwrap_or(row.start_at);
    let language = language_of(place_locale(db, &place).await?.as_deref());
    let own = visit_manage_link(db, &place, &row).await?;
    let filled = |text: String| (!text.is_empty()).then_some(text);
    let holder = opportunity_holder(db, &place, &row).await?;
    let linked = with_opportunities(&ctx, db, &place, load_bookings(db, &place, holder.as_slice()).await?).await?.into_iter().find_map(|row| row.opportunity_id);
    let mut view = booking_view(&ctx).await?;
    view.mine = booked_contacts(&ctx, db, &place, std::slice::from_ref(&row)).await?.into_keys().collect();
    let mut location = row.location.clone();
    if !view.reads_given(&row) && str_of(&location, "kind") == Some("customer") {
        location["address"] = Value::Null;
    }
    let mut told = Vec::new();
    if times.is_some() {
        let cal = get_object(db, &place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
        let whom = str_of(&input, "contactId").unwrap_or(&row.contact_id);
        let zone = zone_for_contact(db, &place, &source_of(&row), &row.time_zone, whom, &cal.data, ctx.now()).await?;
        let home = home_zone(&row, &cal.data);
        told = clocks(&zone, home.as_deref());
    }
    let theirs = match str_of(&input, "contactId") {
        Some(to) if to != row.contact_id => merged_into(db, &place, &row.contact_id).await?.iter().any(|gone| gone == to),
        _ => true,
    };
    Ok(json!({
        "clocks": told,
        "with": if theirs { with_names(db, &place, &row, start).await? } else { None },
        "location": filled(location_words(&location, language)).filter(|_| theirs),
        "manageLink": filled(with_booking_links(booking_origin(&ctx).await?.as_deref(), &own)).filter(|_| view.reads_given(&row) && theirs),
        "opportunityId": linked.as_deref().filter(|_| theirs),
        "opportunityGone": theirs && holder.is_some() && linked.is_none(),
        "theirs": theirs,
    }))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool {
            input: z::object([("bookingId", id().optional()), ("calendarId", id().optional().describe("Of a class with a place free, which has no booking yet: only its clocks are told.")), ("contactId", id().optional().describe("Whom the message goes to: whom it is with, where and the link are told only when the appointment is theirs.")), ("start", bounded_offset_instant().optional()), ("times", z::array(bounded_offset_instant()).optional())]),
            output: z::object([("clocks", z::array(z::object([("at", z::string()), ("zone", z::string()), ("name", z::string().nullable())]))), ("with", z::string().nullable()), ("location", z::string().nullable()), ("manageLink", z::string().nullable()), ("opportunityId", id().nullable()), ("opportunityGone", z::boolean().describe("True when the Opportunity it was linked to is in the trash or out of reach.")), ("theirs", z::boolean().describe("False when the appointment is with another Contact than contactId."))]),
            handler: handler(said),
            ..defs::calendars_bookings_said()
        },
        Tool {
            input: event_job_input(),
            output: z::object([("bookingId", id().nullable()), ("sent", z::number().int()), ("moved", z::number().int()), ("dropped", z::number().int()), ("skipped", z::string().nullable())]),
            handler: handler(send),
            ..defs::calendars_reminders_send()
        },
        Tool {
            input: z::object([("bookingId", id()), ("contactId", id().optional()), ("originalDate", local_date().optional()), ("start", bounded_offset_instant()), ("also", z::array(id()).optional())]),
            output: z::object([("due", z::boolean()), ("reason", z::string().nullable())]),
            handler: handler(due),
            ..defs::calendars_reminders_due()
        },
        Tool {
            input: z::object([("contactId", id()), ("messageIds", z::array(id()).min(1).max(20)), ("reply", z::string())]),
            output: z::object([("bookingId", id().nullable())]),
            handler: handler(answered),
            ..defs::calendars_reminders_answer()
        },
    ]
}
