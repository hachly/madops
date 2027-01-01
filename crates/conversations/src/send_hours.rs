// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode};
use madops_base::json::{iso_ms, js_cmp};
use madops_base::record::Place;
use madops_base::shared::phone::{contact_zone, zone_from_home};
use madops_base::shared::wall_clock::{
    DEFAULT_SEND_HOURS, OpenHours, add_days, date_of, in_words, instant_at, is_time_zone,
    shut_until, start_of_day,
};
use serde_json::{Value, json};

use crate::calls::{ContactInfo, call_tool};
use crate::util::{num, one_of, p};

pub const BULK_SENDING: &str = "records.bulk.sending";
pub const SEND_WINDOWS: &str = "workflows.send-windows.get";
pub const SETTINGS_GET: &str = "settings.get";
pub const SEND_WINDOW_CHECK: &str = "conversations.send-window.check";

fn earlier(a: &str, b: &str) -> bool {
    js_cmp(a, b) == std::cmp::Ordering::Less
}

#[derive(Default)]
struct OwnHours {
    zone: Option<String>,
    hours: Option<(String, String)>,
    days: Option<HashSet<i64>>,
}

async fn own_hours(ctx: &Ctx, job: Option<&str>, contact_id: Option<&str>) -> Result<OwnHours, Error> {
    let (Some(job), Some(contact_id)) = (job, contact_id) else { return Ok(OwnHours::default()) };
    let read = call_tool(ctx, BULK_SENDING, json!({ "jobId": job, "recordId": contact_id }), None).await?.answered_or(&[ErrorCode::NotFound])?;
    let Some(own) = read else { return Ok(OwnHours::default()) };
    let zone = own["zone"].as_str().filter(|z| !z.is_empty() && is_time_zone(z)).map(str::to_owned);
    let (opens, closes) = (own["hours"]["opens"].as_str().unwrap_or(""), own["hours"]["closes"].as_str().unwrap_or(""));
    if !earlier(opens, closes) {
        return Ok(OwnHours { zone, ..OwnHours::default() });
    }
    let days = own["hours"]["days"].as_array().map_or_else(HashSet::new, |d| d.iter().filter_map(Value::as_i64).collect());
    Ok(OwnHours { zone, hours: Some((opens.to_owned(), closes.to_owned())), days: Some(days) })
}

async fn rule_of(ctx: &Ctx, purpose: &str) -> Result<Value, Error> {
    let read = call_tool(ctx, SEND_WINDOWS, json!({}), None).await?.answered()?;
    Ok(read
        .as_ref()
        .and_then(|d| d.get("windows"))
        .and_then(Value::as_array)
        .and_then(|ws| {
            ws.iter()
                .find(|w| w.get("purpose").and_then(Value::as_str) == Some(purpose))
        })
        .cloned()
        .unwrap_or(Value::Null))
}

fn hours_in(rule: &Value) -> Option<(String, String)> {
    let opens = rule["window"]["opens"].as_str()?;
    let closes = rule["window"]["closes"].as_str()?;
    earlier(opens, closes).then(|| (opens.to_owned(), closes.to_owned()))
}

async fn zone_of(ctx: &Ctx, contact: Option<&ContactInfo>, at: i64) -> Result<String, Error> {
    let text = |key: &str| contact.and_then(|c| c.get(key)).and_then(Value::as_str);
    if let Some(zone) = contact_zone(text("timeZone"), text("phone"), at) {
        return Ok(zone);
    }
    let home = sub_account_zone(ctx).await?.unwrap_or_else(|| "UTC".to_owned());
    Ok(zone_from_home(text("phone"), contact.and_then(|c| c.get("address")), &home, at))
}

pub struct WaitAsk<'a> {
    pub purpose: &'a str,
    pub contact: Option<&'a ContactInfo>,
    pub capped: bool,
    pub quiet: &'a HashSet<String>,
    pub bulk_job_id: Option<&'a str>,
    pub at: i64,
}

pub struct Wait {
    pub until: i64,
    pub zone: String,
    pub reason: String,
}

pub async fn window_wait(
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    g: &WaitAsk<'_>,
) -> Result<Option<Wait>, Error> {
    let rule = rule_of(ctx, g.purpose).await?;
    let of_contact = |key: &str| g.contact.and_then(|c| c.get(key)).and_then(Value::as_str);
    let capped = of_contact("id").filter(|_| g.capped);
    let cap = capped.and_then(|id| Some((id, rule["capPerDay"].as_i64()?)));
    let own = own_hours(ctx, g.bulk_job_id, of_contact("id")).await?;
    let own_zone = own.zone.filter(|_| own.hours.is_some());
    let hours = own.hours.or_else(|| hours_in(&rule));
    if hours.is_none() && cap.is_none() && g.quiet.is_empty() {
        return Ok(None);
    }
    let zone = match own_zone {
        Some(zone) => zone,
        None => zone_of(ctx, g.contact, g.at).await?,
    };
    let today = date_of(g.at, &zone).into_string();
    let (opens, closes) = match &hours {
        Some((opens, closes)) => (opens.as_str(), closes.as_str()),
        None => (DEFAULT_SEND_HOURS.opens, DEFAULT_SEND_HOURS.closes),
    };
    let window = hours.as_ref().map(|_| OpenHours { opens, closes });
    if let Some(until) = shut_until(window, g.quiet, &zone, g.at, own.days.as_ref()) {
        let why = if g.quiet.contains(&today) {
            format!("{today} is a quiet date of this workflow")
        } else {
            format!(
                "it is outside the {} send window ({opens} to {closes})",
                g.purpose
            )
        };
        let then = in_words(until, &zone);
        return Ok(Some(Wait {
            until,
            reason: format!("Waiting for the send window: {why} in {zone}; it sends {then}."),
            zone,
        }));
    }
    let Some((contact_id, cap)) = cap else {
        return Ok(None);
    };
    let tomorrow = add_days(&today, 1);
    db.query(
        "SELECT pg_advisory_xact_lock(hashtextextended('conversations.daily-limit:' || $1, 0))",
        &[p(contact_id)],
    )
    .await?;
    let sent = one_of(
        db,
        "SELECT count(*) AS n FROM conversations c JOIN messages m ON m.sub_account_id = c.sub_account_id AND m.account_id = c.account_id AND m.conversation_id = c.id
          WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.contact_id = $3 AND m.direction = 'outbound' AND m.purpose = $4
            AND m.status NOT IN ('blocked', 'cancelled', 'failed', 'undelivered') AND coalesce(m.scheduled_for, m.at) >= $5 AND coalesce(m.scheduled_for, m.at) < $6",
        &[
            p(place.sub_account_id.as_str()),
            p(place.account_id.as_str()),
            p(contact_id),
            p(g.purpose),
            p(iso_ms(start_of_day(&today, &zone))),
            p(iso_ms(start_of_day(tomorrow.as_str(), &zone))),
        ],
    )
    .await?
    .map_or(0.0, |r| num(&r, "n"));
    if sent < cap as f64 {
        return Ok(None);
    }
    let until = instant_at(tomorrow.as_str(), opens, &zone);
    Ok(Some(Wait {
        until,
        reason: format!(
            "Waiting for tomorrow: this Contact already got {cap} {} message{} today, the most the send window allows in a day ({zone}); it sends from {}.",
            g.purpose,
            if cap == 1 { "" } else { "s" },
            in_words(until, &zone)
        ),
        zone,
    }))
}

async fn sub_account_zone(ctx: &Ctx) -> Result<Option<String>, Error> {
    let read = call_tool(
        ctx,
        SETTINGS_GET,
        json!({ "key": "general.time-zone" }),
        None,
    )
    .await?
    .answered()?;
    Ok(read
        .as_ref()
        .and_then(|d| d.get("value"))
        .and_then(Value::as_str)
        .filter(|v| is_time_zone(v))
        .map(str::to_owned))
}
