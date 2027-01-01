// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::record::{db_of, derived_id, invalid, one, place_of, text};
use madops_base::tool::{Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::defs;
use crate::schemas::{BUILT_IN_STATUSES, channel_kind, email_address, id, local_time, status};
use crate::store::{LOCK, Obj, get_object, insert_object, kinds, list_objects, log_object, save_object_at};
use crate::tools::calendars::{live_calendar, save_calendar};
use crate::tools::common::str_of;

fn message_input() -> z::Schema {
    z::object([
        ("channel", channel_kind()),
        ("channelAccountId", id().optional()),
        ("from", z::string().max(320).optional()),
        ("subject", z::string().max(300).optional()),
    ])
    .extend(message_words())
}

fn message_words() -> Vec<(&'static str, z::Schema)> {
    vec![
        ("body", z::string().max(10_000).describe("What it says; empty when an approved template says it.")),
        ("templateId", id().optional().describe("The approved WhatsApp template it goes as. WhatsApp delivers any other text only within 24 hours of the Contact's last message.")),
        ("variables", z::record(z::string(), z::string().max(1_000)).optional().describe("What fills each blank of the template, with booking merge fields.")),
    ]
}

fn check_messages(messages: Option<&Value>, path: &str) -> Result<(), Error> {
    for (i, m) in messages.and_then(Value::as_array).into_iter().flatten().enumerate() {
        let template = str_of(m, "templateId").is_some();
        if template && str_of(m, "channel") != Some("whatsapp") {
            return Err(invalid(format!("{path}.{i}.templateId"), "Only a WhatsApp message goes as a template.").into());
        }
        if let Some((name, _)) = m.get("variables").and_then(Value::as_object).into_iter().flatten().find(|(_, words)| words.as_str().is_none_or(str::is_empty)) {
            return Err(invalid(format!("{path}.{i}.variables.{name}"), format!("Choose what fills {{{{{name}}}}}.")).into());
        }
        if !template && str_of(m, "body").is_none_or(str::is_empty) {
            return Err(invalid(format!("{path}.{i}.body"), "Write what it says.").into());
        }
    }
    Ok(())
}

fn status_out(obj: &Obj) -> Value {
    json!({ "id": obj.id, "name": obj.data.get("name"), "color": obj.data.get("color"), "builtIn": false })
}

async fn status_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    db.query("SELECT pg_advisory_xact_lock(hashtextextended('calendars:statuses:' || $1, 0))", &[text(&place.sub_account_id)]).await?;
    let name = str_of(&input, "name").unwrap_or("");
    let own = list_objects(db, &place, kinds::STATUS, Some(false), None).await?;
    let lower = madops_base::shared::js::to_lower(name);
    let taken = BUILT_IN_STATUSES.iter().map(|s| (*s).to_owned()).chain(own.iter().map(|s| s.str("name").unwrap_or("").to_owned()));
    if taken.into_iter().any(|t| madops_base::shared::js::to_lower(&t) == lower) {
        return Err(invalid("name", format!("A status called {name} already exists.")).into());
    }
    let data = json!({ "name": name, "color": input.get("color").cloned().unwrap_or(Value::Null) });
    let made = insert_object(db, &place, kinds::STATUS, &new_id(), &data, None).await?;
    log_object(&ctx, None, &made);
    Ok(status_out(&made))
}

async fn status_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let current = get_object(db, &place, kinds::STATUS, str_of(&input, "id").unwrap_or(""), LOCK).await?;
    let at = madops_base::json::iso_ms(ctx.now());
    let saved = save_object_at(db, &place, &current, &current.data, Some(&at)).await?;
    log_object(&ctx, Some(&current), &saved);
    Ok(status_out(&saved))
}

fn set(data: &mut Value, key: &str, value: Value) {
    if let Value::Object(map) = data {
        map.insert(key.into(), value);
    }
}

async fn notifications(input: Value, ctx: Ctx) -> Result<Value, Error> {
    for path in ["confirmations", "cancellations", "reschedules"] {
        check_messages(input.get(path), path)?;
    }
    check_messages(input.get("followUp").and_then(|f| f.get("messages")), "followUp.messages")?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let current = live_calendar(db, &place, str_of(&input, "calendarId").unwrap_or(""), true).await?;
    let mut next = current.data.clone();
    set(&mut next, "confirmations", input.get("confirmations").cloned().unwrap_or(Value::Null));
    set(&mut next, "notifyStaff", input.get("notifyStaff").cloned().unwrap_or(Value::Null));
    if let Some(v) = input.get("cancellations") {
        set(&mut next, "cancellationMessages", v.clone());
    }
    if let Some(v) = input.get("reschedules") {
        set(&mut next, "rescheduleMessages", v.clone());
    }
    if let Some(v) = input.get("followUp") {
        set(&mut next, "followUp", v.clone());
    }
    if let Some(Value::Array(emails)) = input.get("notifyEmails") {
        let mut seen: Vec<Value> = Vec::new();
        for e in emails {
            if !seen.contains(e) {
                seen.push(e.clone());
            }
        }
        set(&mut next, "notifyEmails", Value::Array(seen));
    }
    let saved = save_calendar(&ctx, db, &place, &current, &next, None).await?;
    let confirmations: Vec<Value> = saved
        .data
        .get("confirmations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|c| json!({ "channel": c.get("channel"), "body": c.get("body") }))
        .collect();
    Ok(json!({ "calendarId": saved.id, "confirmations": confirmations, "notifyStaff": saved.data.get("notifyStaff") }))
}

async fn reminders(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let list = input.get("reminders").and_then(Value::as_array).cloned().unwrap_or_default();
    for (i, r) in list.iter().enumerate() {
        if r.get("minutesBefore").and_then(Value::as_f64).unwrap_or(0.0) <= 0.0 {
            return Err(invalid(format!("reminders.{i}.minutesBefore"), "A reminder must come before the start: give a number of minutes above 0.").into());
        }
    }
    check_messages(input.get("reminders"), "reminders")?;
    let window = input.get("window").cloned().unwrap_or(Value::Null);
    if window.is_object() {
        let opens = str_of(&window, "opens").unwrap_or("");
        let closes = str_of(&window, "closes").unwrap_or("");
        if madops_base::json::js_cmp(closes, opens) != std::cmp::Ordering::Greater {
            return Err(invalid("window.closes", "The send window closes before it opens.").into());
        }
    }
    let current = live_calendar(db, &place, str_of(&input, "calendarId").unwrap_or(""), true).await?;
    let mut next = current.data.clone();
    set(&mut next, "reminders", Value::Array(list));
    set(&mut next, "reminderWindow", window);
    let saved = save_calendar(&ctx, db, &place, &current, &next, None).await?;
    let out: Vec<Value> = saved
        .data
        .get("reminders")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|r| json!({ "minutesBefore": r.get("minutesBefore"), "channel": r.get("channel") }))
        .collect();
    Ok(json!({ "calendarId": saved.id, "reminders": out, "window": saved.data.get("reminderWindow") }))
}

async fn status_list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let custom = list_objects(db_of(&ctx)?, &place, kinds::STATUS, Some(false), None).await?;
    let mut statuses: Vec<Value> = BUILT_IN_STATUSES.iter().map(|name| json!({ "id": derived_id(&["booking-status", name]), "name": name, "color": null, "builtIn": true })).collect();
    statuses.extend(custom.iter().map(status_out));
    Ok(json!({ "statuses": statuses }))
}

async fn money_held(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let held = one(
        db_of(&ctx)?,
        "SELECT EXISTS (SELECT 1 FROM calendar_objects WHERE sub_account_id = $1 AND account_id = $2 AND jsonb_path_exists(data, 'lax $.**.amountMicros ? (@ > 0)')) AS held",
        &[text(&place.sub_account_id), text(&place.account_id)],
    )
    .await?;
    Ok(json!({ "held": held.and_then(|r| r.bool("held")) == Some(true) }))
}

pub fn tools() -> Vec<Tool> {
    let window = || z::object([("opens", local_time()), ("closes", local_time())]);
    vec![
        Tool {
            input: z::object([("name", z::string().trim().min(1).max(100)), ("color", z::string().trim().max(40).optional())]),
            output: status(),
            handler: handler(status_create),
            ..defs::calendars_statuses_create()
        },
        Tool { input: z::object([("id", id())]), output: status(), handler: handler(status_delete), ..defs::calendars_statuses_delete() },
        Tool { input: z::object([]), output: z::object([("statuses", z::array(status()))]), handler: handler(status_list), ..defs::calendars_statuses_list() },
        Tool {
            input: z::object([
                ("calendarId", id()),
                ("confirmations", z::array(message_input()).max(10)),
                ("notifyStaff", z::boolean().default(json!(true))),
                ("cancellations", z::array(message_input()).max(10).nullable().optional()),
                ("reschedules", z::array(message_input()).max(10).nullable().optional()),
                (
                    "followUp",
                    z::object([("minutesAfter", z::number().int().min(0.0).max(43_200.0)), ("messages", z::array(message_input()).min(1).max(10))]).nullable().optional(),
                ),
                ("notifyEmails", z::array(email_address()).max(10).optional().describe("Further addresses (staff outside the booked team) emailed of each booking made, moved or cancelled.")),
            ]),
            output: z::object([
                ("calendarId", id()),
                ("confirmations", z::array(z::object([("channel", channel_kind()), ("body", z::string())]))),
                ("notifyStaff", z::boolean()),
            ]),
            handler: handler(notifications),
            ..defs::calendars_notifications_update()
        },
        Tool {
            input: z::object([
                ("calendarId", id()),
                (
                    "reminders",
                    z::array(z::object([
                        ("minutesBefore", z::number().int()),
                        ("channel", channel_kind()),
                        ("channelAccountId", id().optional()),
                        ("confirm", z::boolean().optional().describe("Whether it asks the Contact to confirm the appointment.")),
                    ]).extend(message_words()))
                    .max(10),
                ),
                ("window", window().nullable()),
            ]),
            output: z::object([
                ("calendarId", id()),
                ("reminders", z::array(z::object([("minutesBefore", z::number().int()), ("channel", channel_kind())]))),
                ("window", window().nullable()),
            ]),
            handler: handler(reminders),
            ..defs::calendars_reminders_set()
        },
        Tool { input: z::object([]), output: z::object([("held", z::boolean())]), handler: handler(money_held), ..defs::calendars_money_held_get() },
    ]
}
