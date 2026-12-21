// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::shared::js::date_utc;
use madops_base::shared::wall_clock::{add_days, date_of, offset_at, weekday_of};
use serde_json::{Value, json};

const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
const MINUTE: i64 = 60_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub opens: String,
    pub closes: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BusinessHours {
    pub time_zone: String,
    pub weekly: Vec<(String, Vec<Window>)>,
    pub exceptions: Vec<(String, Vec<Window>)>,
}

fn windows_of(value: Option<&Value>) -> Vec<Window> {
    value
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |items| {
            items
                .iter()
                .map(|w| Window {
                    opens: w
                        .get("opens")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    closes: w
                        .get("closes")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                })
                .collect()
        })
}

fn days_of(value: Option<&Value>, key: &str) -> Vec<(String, Vec<Window>)> {
    value
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |items| {
            items
                .iter()
                .map(|d| {
                    (
                        d.get(key).and_then(Value::as_str).unwrap_or("").to_owned(),
                        windows_of(d.get("windows")),
                    )
                })
                .collect()
        })
}

impl BusinessHours {
    pub fn from_value(value: &Value) -> Self {
        Self {
            time_zone: value
                .get("timeZone")
                .and_then(Value::as_str)
                .unwrap_or("UTC")
                .to_owned(),
            weekly: days_of(value.get("weekly"), "day"),
            exceptions: days_of(value.get("exceptions"), "date"),
        }
    }
}

pub fn always_open() -> BusinessHours {
    BusinessHours {
        time_zone: "UTC".to_owned(),
        weekly: ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]
            .iter()
            .map(|d| {
                (
                    (*d).to_owned(),
                    vec![Window {
                        opens: "00:00".to_owned(),
                        closes: "24:00".to_owned(),
                    }],
                )
            })
            .collect(),
        exceptions: Vec::new(),
    }
}

pub fn always_open_value() -> Value {
    let weekly: Vec<Value> = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]
        .iter()
        .map(|d| json!({ "day": d, "windows": [{ "opens": "00:00", "closes": "24:00" }] }))
        .collect();
    json!({ "timeZone": "UTC", "weekly": weekly, "exceptions": [] })
}

fn number(part: Option<&str>) -> Option<i64> {
    part.map(madops_base::shared::js::number)
        .filter(|n| n.is_finite())
        .map(|n| n as i64)
}

fn zoned(date: &str, time: &str, zone: &str) -> i64 {
    let mut d = date.split('-');
    let (y, m, day) = (number(d.next()), number(d.next()), number(d.next()));
    let (hh, mm) = if time == "24:00" {
        (Some(24), Some(0))
    } else {
        let mut t = time.split(':');
        (number(t.next()), number(t.next()))
    };
    let guess = date_utc(
        y.unwrap_or(1970),
        m.unwrap_or(1) - 1,
        day.unwrap_or(1),
        hh.unwrap_or(0),
        mm.unwrap_or(0),
        0,
    );
    let first = guess - offset_at(guess, zone);
    guess - offset_at(first, zone)
}

fn windows_on(date: &str, hours: &BusinessHours) -> Vec<(i64, i64)> {
    let exception = hours.exceptions.iter().find(|(d, _)| d == date);
    let day = weekday_of(date)
        .and_then(|w| DAYS.get(w as usize).copied())
        .unwrap_or("");
    let windows: &[Window] = match exception {
        Some((_, w)) => w,
        None => hours
            .weekly
            .iter()
            .find(|(d, _)| d == day)
            .map_or(&[], |(_, w)| w.as_slice()),
    };
    windows
        .iter()
        .map(|w| {
            (
                zoned(date, &w.opens, &hours.time_zone),
                zoned(date, &w.closes, &hours.time_zone),
            )
        })
        .filter(|(a, b)| b > a)
        .collect()
}

pub fn add_business_minutes(start: i64, minutes: f64, hours: &BusinessHours) -> Option<i64> {
    let mut left = minutes * MINUTE as f64;
    let mut date = date_of(start - 86_400_000, &hours.time_zone).into_string();
    for _ in 0..400 {
        for (open, close) in windows_on(&date, hours) {
            let from = open.max(start);
            if from >= close {
                continue;
            }
            if (close - from) as f64 >= left {
                return Some(from + left as i64);
            }
            left -= (close - from) as f64;
        }
        date = add_days(&date, 1).into_string();
    }
    None
}

pub fn business_minutes_between(from: i64, to: i64, hours: &BusinessHours) -> i64 {
    if to <= from {
        return 0;
    }
    let mut total = 0i64;
    let mut date = date_of(from - 86_400_000, &hours.time_zone).into_string();
    for _ in 0..400 {
        for (open, close) in windows_on(&date, hours) {
            let a = open.max(from);
            let b = close.min(to);
            if b > a {
                total += b - a;
            }
        }
        if zoned(&date, "00:00", &hours.time_zone) > to {
            break;
        }
        date = add_days(&date, 1).into_string();
    }
    (total as f64 / MINUTE as f64 + 0.5).floor() as i64
}

pub fn is_open_at(at: i64, hours: &BusinessHours) -> bool {
    windows_on(&date_of(at, &hours.time_zone), hours)
        .iter()
        .any(|(open, close)| at >= *open && at < *close)
}
