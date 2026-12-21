// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::shared::wall_clock::date_of;
use madops_base::z;
use madops_base::z::{PathItem, RefineParams};
use serde_json::{Value, json};

pub const BUSINESS_HOURS: &str = "general.business-hours";

const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

fn day_name(day: &str) -> &'static str {
    match day {
        "mon" => "Monday",
        "tue" => "Tuesday",
        "wed" => "Wednesday",
        "thu" => "Thursday",
        "fri" => "Friday",
        "sat" => "Saturday",
        _ => "Sunday",
    }
}

fn local_time() -> z::Schema {
    z::string().regex("^([01]\\d|2[0-3]):[0-5]\\d$", Some("a time of day as HH:MM, such as 09:30"))
}

fn weekday() -> z::Schema {
    z::enumeration(&DAYS)
}

fn open_window() -> z::Schema {
    z::object([("opens", local_time()), ("closes", z::union(vec![local_time(), z::literal(json!("24:00"))]))]).refine(
        |w: &Value| {
            let opens = w.get("opens").and_then(Value::as_str).unwrap_or("");
            let closes = w.get("closes").and_then(Value::as_str).unwrap_or("");
            opens < closes
        },
        "A window closes after it opens.",
    )
}

fn distinct(items: Option<&Value>, key: &str) -> bool {
    let list = items.and_then(Value::as_array).cloned().unwrap_or_default();
    let keys: HashSet<String> = list.iter().map(|item| item.get(key).map(Value::to_string).unwrap_or_default()).collect();
    keys.len() == list.len()
}

pub fn business_hours_value() -> z::Schema {
    z::object([
        ("weekly", z::array(z::object([("day", weekday()), ("windows", z::array(open_window()).min(1))]))),
        (
            "exceptions",
            z::array(z::object([
                ("date", z::bounded_local_date()),
                ("windows", z::array(open_window()).default(json!([]))),
                ("name", z::string().trim().min(1).max(100).optional()),
            ]))
            .default(json!([])),
        ),
    ])
    .refine_with(
        |h: Option<&Value>| distinct(h.and_then(|h| h.get("weekly")), "day"),
        RefineParams { message: Some("Give each day once.".into()), path: vec![PathItem::Key("weekly".into())], ..RefineParams::default() },
    )
    .refine_with(
        |h: Option<&Value>| distinct(h.and_then(|h| h.get("exceptions")), "date"),
        RefineParams { message: Some("Give each date once.".into()), path: vec![PathItem::Key("exceptions".into())], ..RefineParams::default() },
    )
}

fn window_out() -> z::Schema {
    z::object([("opens", z::string()), ("closes", z::string())])
}

pub fn business_hours() -> z::Schema {
    z::object([
        ("timeZone", z::string()),
        ("weekly", z::array(z::object([("day", weekday()), ("windows", z::array(window_out()))]))),
        ("exceptions", z::array(z::object([("date", z::string()), ("windows", z::array(window_out())), ("name", z::string().optional())]))),
    ])
}

fn windows_text(windows: &[Value]) -> String {
    if windows.is_empty() {
        return "closed".into();
    }
    windows
        .iter()
        .map(|w| format!("{} to {}", w.get("opens").and_then(Value::as_str).unwrap_or(""), w.get("closes").and_then(Value::as_str).unwrap_or("")))
        .collect::<Vec<_>>()
        .join(" and ")
}

fn windows_of(value: &Value) -> Vec<Value> {
    value.get("windows").and_then(Value::as_array).cloned().unwrap_or_default()
}

pub fn hours_text(hours: &Value, today: &str, upcoming: usize) -> String {
    let weekly = hours.get("weekly").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut runs: Vec<(&'static str, &'static str, String)> = Vec::new();
    for day in DAYS {
        let windows = weekly.iter().find(|d| d.get("day").and_then(Value::as_str) == Some(day)).map(windows_of).unwrap_or_default();
        let text = windows_text(&windows);
        match runs.last_mut() {
            Some(last) if last.2 == text => last.1 = day_name(day),
            _ => runs.push((day_name(day), day_name(day), text)),
        }
    }
    let index = |name: &str| DAYS.iter().position(|d| day_name(d) == name).map_or(-1, |i| i as i64);
    let next = |a: &str, b: &str| index(b) - index(a) == 1;
    let week = runs
        .iter()
        .map(|(from, to, text)| {
            let span = if from == to { (*from).to_owned() } else { format!("{from} {} {to}", if next(from, to) { "and" } else { "to" }) };
            format!("{span} {text}")
        })
        .collect::<Vec<_>>()
        .join("; ");
    let mut exceptions: Vec<Value> = hours
        .get("exceptions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.get("date").and_then(Value::as_str).unwrap_or("") >= today)
        .collect();
    exceptions.sort_by(|a, b| {
        let (a, b) = (a.get("date").and_then(Value::as_str).unwrap_or(""), b.get("date").and_then(Value::as_str).unwrap_or(""));
        a.cmp(b)
    });
    let dates: Vec<String> = exceptions
        .iter()
        .take(upcoming)
        .map(|e| {
            let windows = windows_of(e);
            let date = e.get("date").and_then(Value::as_str).unwrap_or("");
            let name = e.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()).map(|n| format!(" ({n})")).unwrap_or_default();
            if windows.is_empty() { format!("Closed on {date}{name}") } else { format!("Open {date} {}{name}", windows_text(&windows)) }
        })
        .collect();
    let zone = hours.get("timeZone").and_then(Value::as_str).unwrap_or("");
    let tail = if dates.is_empty() { String::new() } else { format!(" {}.", dates.join(". ")) };
    format!("{week} (times in {zone}).{tail}")
}

pub fn today_in(time_zone: &str, now: i64) -> String {
    date_of(now, time_zone).to_string()
}
