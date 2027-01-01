// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::{Error, ErrorCode};
use madops_base::js::{date_parse, encode_uri_component};
use madops_base::kit::{fix_page, reader_as};
use madops_base::kit::staff_mail::{MailReader, cut, mail_input, mail_output, one_line, told, unseen};
use madops_base::record::country::user_time_zones;
use madops_base::record::{db_of, place_of};
use madops_base::shared::email_layout::EmailBlock;
use madops_base::shared::phone::display_phone;
use madops_base::shared::wall_clock::{date_of, time_in_words};
use madops_base::shared::words::words;
use madops_base::tenant::{Principal, PrincipalKind};
use madops_base::tool::{Tool, handler};
use madops_base::z;
use serde_json::Value;

use crate::availability::handed_over;
use crate::booking::{booked_contacts, calendar_zone, load_bookings, staff_names, visible_booking};
use crate::defs;
use crate::sight::hidden_calendars;
use crate::store::{Find, get_object, kinds};
use crate::time::{Clock, DAY, date_tile, spoken_clock, spoken_for, zone_name};
use crate::tools::bookings::{notification_names, strings_of};
use crate::tools::common::{booking_view, str_of};
use crate::tools::reminders::place_line;

const CALENDAR_NAME: usize = 60;

fn when(mail: &MailReader, at: i64, zone: &str) -> String {
    let year = (at - mail.now).abs() > 300 * DAY;
    if mail.language == "en" {
        let said = spoken_clock(at, zone, year, mail.clock);
        return said.strip_suffix(&zone_name(at, zone)).unwrap_or(&said).trim_end().to_owned();
    }
    spoken_for(at, zone, year, Some(&mail.language), Some(zone))
}

fn tile(mail: &MailReader, title: String, start: i64, end: i64, zone: &str, lines: Vec<String>) -> EmailBlock {
    let tile = date_tile(start, end, zone, Some(&mail.language), Some(zone));
    let time = |at: i64| time_in_words(at, zone, if mail.language == "en" { mail.clock } else { Clock::H24 });
    let until = if date_of(end, zone) == date_of(start, zone) { time(end) } else { when(mail, end, zone) };
    let hours = format!("{} – {until} {}", time(start), zone_name(start, zone));
    EmailBlock::Ticket { weekday: tile.weekday, day: tile.day, month: tile.month, title, lines: [hours].into_iter().chain(lines).collect() }
}

async fn describe(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let me = str_of(&input, "userId").unwrap_or_default().to_owned();
    let user = Principal { kind: PrincipalKind::User, id: me.clone(), on_behalf_of: None };
    let Some(reader) = reader_as(&ctx, user, "calendars.bookings.get").await? else { return Ok(unseen(&input)) };
    let mail = MailReader::of(&input, ctx.now());
    let what = str_of(&input, "what").unwrap_or_default();
    let id = str_of(&input, "id").unwrap_or_default();
    let class = what.starts_with("class-");
    let start = str_of(&input, "start").and_then(date_parse).unwrap_or(0);
    let end = str_of(&input, "end").and_then(date_parse);
    let own = user_time_zones(db, &place.account_id, std::slice::from_ref(&me)).await?.remove(&me);
    let say = |key: &str, name: &str| words(&mail.language, &format!("server.staff.{key}"), &[("name", name)]);
    let with = |names: Option<String>| names.map(|names| words(&mail.language, "server.reminder.with", &[("names", &names)]));

    if class {
        let cal = get_object(db, &place, kinds::CALENDAR, id, Find { lock: false, trash: true }).await?;
        let users = strings_of(input.get("userIds"));
        if !users.contains(&me) && !strings_of(input.get("previousUserIds")).contains(&me) && hidden_calendars(&reader, db, &place).await?.contains(&cal.id) {
            return Ok(unseen(&input));
        }
        let zone = own.unwrap_or_else(|| calendar_zone(&cal.data, "UTC"));
        let name = cut(&one_line(cal.str("name").unwrap_or("")), CALENDAR_NAME);
        let places: i64 = load_bookings(db, &place, &strings_of(input.get("bookingIds"))).await?.iter().map(|b| b.seats).sum();
        let subject = format!("{name}, {}", when(&mail, start, &zone));
        let (subject, label, now_with) = if what == "class-cancelled" {
            (mail.notice("classCancelled", &[("name", &subject)]), mail.notice("cancelled", &[]), None)
        } else {
            (mail.notice("classGiven", &[("name", &subject)]), mail.notice("classGivenTo", &[]), staff_names(db, &users).await?)
        };
        let blocks = [
            EmailBlock::Sender { name: name.clone(), at: mail.at(mail.now), source: label, picture: None, mark: None },
            tile(&mail, String::new(), start, end.unwrap_or(start), &zone, with(now_with).into_iter().collect()),
            EmailBlock::Rows { rows: vec![(mail.notice("booked", &[]), places.to_string())] },
        ];
        let page = format!("calendars?class={}&at={}", cal.id, encode_uri_component(str_of(&input, "start").unwrap_or_default()));
        return told(&subject, "", &blocks, Some(fix_page(Some(place.sub_account_id.as_str()), &page)), &mail.notice("openClass", &[]));
    }

    let row = match visible_booking(&reader, db, &place, id, false).await {
        Ok(found) => found.row,
        Err(Error::Tool(error)) if matches!(error.code, ErrorCode::NotFound | ErrorCode::Forbidden) => return Ok(unseen(&input)),
        Err(error) => return Err(error),
    };
    let cal = get_object(db, &place, kinds::CALENDAR, &row.calendar_id, Find { lock: false, trash: true }).await?;
    let zone = own.unwrap_or_else(|| calendar_zone(&cal.data, &row.time_zone));
    let calendar = cut(&one_line(cal.str("name").unwrap_or("")), CALENDAR_NAME);
    let who = notification_names(reader.clone(), place.clone(), vec![row.id.clone()]).await?.remove(&row.id);
    let booked = format!("{calendar}, {}", when(&mail, start, &zone));
    let named = who.as_ref().map_or_else(|| booked.clone(), |who| format!("{who}, {booked}"));
    let (subject, label) = match what {
        "moved" => (say("movedSubject", &named), "apptMoved"),
        "cancelled" => (say("cancelledSubject", &named), "apptCancelled"),
        "fewer" => (say("fewerSubject", &named), "placesBack"),
        "other-person" => (mail.notice("apptOther", &[("name", &named)]), "apptOtherNow"),
        _ => (who.as_ref().map_or_else(|| say("bookedSubject", &booked), |who| mail.notice("with", &[("about", who), ("text", &booked)])), "apptNew"),
    };
    let label = mail.notice(label, &[]);

    let contacts = booked_contacts(&reader, db, &place, std::slice::from_ref(&row)).await?;
    let mut view = booking_view(&reader).await?;
    view.mine = contacts.keys().cloned().collect();
    let theirs = str_of(&row.location, "kind") == Some("customer");
    let told_place = !theirs || (view.reads_given(&row) && str_of(&row.location, "address").is_some_and(|a| !a.is_empty()));
    let mut lines: Vec<String> = place_line(&row.location, &mail.language).filter(|_| told_place).into_iter().collect();
    let doing = handed_over(db, &place, start, start + 1).await?.remove(&(row.calendar_id.clone(), start)).unwrap_or_else(|| row.user_ids.clone());
    if doing.iter().any(|id| *id != me) {
        lines.extend(with(staff_names(db, &doing).await?));
    }
    let mut blocks = vec![
        EmailBlock::Sender { name: who.clone().unwrap_or_else(|| calendar.clone()), at: mail.at(mail.now), source: label, picture: None, mark: None },
        tile(&mail, calendar, start, end.unwrap_or(start + (row.end_at - row.start_at)), &zone, lines),
    ];
    let mut rows: Vec<(String, String)> = Vec::new();
    if let Some(was) = str_of(&input, "previousStart").and_then(date_parse).filter(|was| *was != start) {
        rows.push((mail.notice("was", &[]), format!("{} {}", when(&mail, was, &zone), zone_name(was, &zone))));
    }
    for (key, label) in [("count", "appointments"), ("places", "givenBack"), ("seats", "kept")] {
        if let Some(n) = input[key].as_i64() {
            rows.push((mail.notice(label, &[]), n.to_string()));
        }
    }
    let contact = contacts.get(&row.id).cloned().unwrap_or_default();
    let reach = |key: &str| str_of(&contact, key).filter(|v| !v.is_empty());
    if let Some(phone) = reach("phone") {
        rows.push((words(&mail.language, "server.chat.phone", &[]), display_phone(phone, None)));
    }
    if let Some(email) = reach("email") {
        rows.push((words(&mail.language, "server.chat.email", &[]), email.to_owned()));
    }
    if !rows.is_empty() {
        blocks.push(EmailBlock::Rows { rows });
    }
    let page = fix_page(Some(place.sub_account_id.as_str()), &format!("calendars/appointments/{}", row.id));
    told(&subject, "", &blocks, Some(page), &mail.open("booking"))
}

pub fn tools() -> Vec<Tool> {
    let ids = || z::array(z::uuid()).max(10_000).optional();
    let count = || z::number().int().min(0.0).optional();
    vec![Tool {
        input: mail_input(vec![
            ("what", z::enumeration(&["booked", "moved", "cancelled", "other-person", "fewer", "class-cancelled", "class-given"])),
            ("start", z::string().max(40)),
            ("end", z::string().max(40).optional()),
            ("previousStart", z::string().max(40).optional()),
            ("count", count()),
            ("places", count()),
            ("seats", count()),
            ("userIds", ids()),
            ("previousUserIds", ids()),
            ("bookingIds", ids()),
        ]),
        output: mail_output(),
        handler: handler(describe),
        ..defs::calendars_notification_describe()
    }]
}
