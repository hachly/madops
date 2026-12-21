// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::json::js_cmp;
use madops_base::shared::js::parts;
use madops_base::shared::phone::contact_zone;
use madops_base::shared::wall_clock::{
    DEFAULT_SEND_HOURS, OpenHours, is_time_zone, offset_at, shut_until,
};
use serde_json::{Value, json};

use crate::calls::call_tool;

pub const BULK_SENDING: &str = "records.bulk.sending";
pub const SEND_WINDOWS: &str = "workflows.send-windows.get";
pub const SETTINGS_GET: &str = "settings.get";

#[derive(Clone, Debug)]
pub struct SendHours {
    pub zone: String,
    opens: String,
    closes: String,
    days: Option<HashSet<i64>>,
}

impl SendHours {
    pub fn opening(&self, at: i64) -> i64 {
        let quiet = HashSet::new();
        shut_until(
            Some(OpenHours {
                opens: &self.opens,
                closes: &self.closes,
            }),
            &quiet,
            &self.zone,
            at,
            self.days.as_ref(),
        )
        .unwrap_or(at)
    }
}

pub struct SendHoursAsk<'a> {
    pub bulk_job_id: Option<&'a str>,
    pub contact_id: &'a str,
    pub purpose: &'a str,
    pub time_zone: Option<&'a str>,
    pub to: &'a str,
    pub now: i64,
}

fn earlier(a: &str, b: &str) -> bool {
    js_cmp(a, b) == std::cmp::Ordering::Less
}

pub async fn send_hours_of(ctx: &Ctx, g: &SendHoursAsk<'_>) -> Result<SendHours, Error> {
    let mut zone: Option<String> = None;
    let mut hours: Option<(String, String)> = None;
    let mut days: Option<HashSet<i64>> = None;
    if let Some(job) = g.bulk_job_id {
        let read = call_tool(
            ctx,
            BULK_SENDING,
            json!({ "jobId": job, "recordId": g.contact_id }),
            None,
        )
        .await?;
        if let Some(own) = read.data() {
            if let Some(z) = own
                .get("zone")
                .and_then(Value::as_str)
                .filter(|z| !z.is_empty() && is_time_zone(z))
            {
                zone = Some(z.to_owned());
            }
            if let Some(h) = own.get("hours").filter(|h| h.is_object()) {
                let opens = h.get("opens").and_then(Value::as_str).unwrap_or("");
                let closes = h.get("closes").and_then(Value::as_str).unwrap_or("");
                if earlier(opens, closes) {
                    hours = Some((opens.to_owned(), closes.to_owned()));
                    days = Some(
                        h.get("days")
                            .and_then(Value::as_array)
                            .map_or_else(HashSet::new, |d| {
                                d.iter().filter_map(Value::as_i64).collect()
                            }),
                    );
                }
            }
        }
    }
    let (opens, closes) = match hours {
        Some(h) => h,
        None => {
            let read = call_tool(ctx, SEND_WINDOWS, json!({}), None).await?;
            let window = read
                .data()
                .and_then(|d| d.get("windows"))
                .and_then(Value::as_array)
                .and_then(|ws| {
                    ws.iter()
                        .find(|w| w.get("purpose").and_then(Value::as_str) == Some(g.purpose))
                })
                .and_then(|w| w.get("window"))
                .filter(|w| w.is_object())
                .map(|w| {
                    (
                        w.get("opens")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        w.get("closes")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                    )
                });
            match window {
                Some((o, c)) if earlier(&o, &c) => (o, c),
                _ => (
                    DEFAULT_SEND_HOURS.opens.to_owned(),
                    DEFAULT_SEND_HOURS.closes.to_owned(),
                ),
            }
        }
    };
    let zone = match zone {
        Some(z) => z,
        None => match contact_zone(g.time_zone, Some(g.to), g.now) {
            Some(z) => z,
            None => sub_account_zone(ctx)
                .await?
                .unwrap_or_else(|| "UTC".to_owned()),
        },
    };
    Ok(SendHours {
        zone,
        opens,
        closes,
        days,
    })
}

async fn sub_account_zone(ctx: &Ctx) -> Result<Option<String>, Error> {
    let read = call_tool(
        ctx,
        SETTINGS_GET,
        json!({ "key": "general.time-zone" }),
        None,
    )
    .await?;
    Ok(read
        .data()
        .and_then(|d| d.get("value"))
        .and_then(Value::as_str)
        .filter(|v| is_time_zone(v))
        .map(str::to_owned))
}

const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

pub fn when_said(at: i64, zone: &str) -> String {
    let p = parts(at + offset_at(at, zone));
    let weekday = WEEKDAYS.get(p.weekday as usize).copied().unwrap_or("");
    let month = MONTHS.get((p.month - 1) as usize).copied().unwrap_or("");
    format!(
        "{weekday} {} {month} at {:02}:{:02} ({zone} time)",
        p.day, p.hour, p.minute
    )
}
