// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub use madops_base::shared::open_hours::WeeklyHours as BusinessHours;
use madops_base::shared::wall_clock::{add_days, date_of, instant_at};
use serde_json::{Value, json};

const MINUTE: i64 = 60_000;

pub fn always_open() -> BusinessHours {
    BusinessHours::from_value(&always_open_value())
}

pub fn always_open_value() -> Value {
    let weekly: Vec<Value> = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]
        .iter()
        .map(|d| json!({ "day": d, "windows": [{ "opens": "00:00", "closes": "24:00" }] }))
        .collect();
    json!({ "timeZone": "UTC", "weekly": weekly, "exceptions": [] })
}

pub fn add_business_minutes(mut start: i64, minutes: f64, hours: &BusinessHours) -> Option<i64> {
    let mut left = minutes * MINUTE as f64;
    let mut date = date_of(start - 86_400_000, &hours.time_zone).into_string();
    for _ in 0..400 {
        for (open, close) in hours.spans_on(&date) {
            let from = open.max(start);
            if from >= close {
                continue;
            }
            if (close - from) as f64 >= left {
                return Some(from + left as i64);
            }
            left -= (close - from) as f64;
            start = close;
        }
        date = add_days(&date, 1).into_string();
    }
    None
}

pub fn business_minutes_between(mut from: i64, to: i64, hours: &BusinessHours) -> i64 {
    if to <= from {
        return 0;
    }
    let mut total = 0i64;
    let mut date = date_of(from - 86_400_000, &hours.time_zone).into_string();
    for _ in 0..400 {
        for (open, close) in hours.spans_on(&date) {
            let a = open.max(from);
            let b = close.min(to);
            if b > a {
                total += b - a;
                from = b;
            }
        }
        if instant_at(&date, "00:00", &hours.time_zone) > to {
            break;
        }
        date = add_days(&date, 1).into_string();
    }
    (total as f64 / MINUTE as f64 + 0.5).floor() as i64
}
