// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet};

use madops_base::shared::js;
use madops_base::z;
use madops_base::z::{PathItem, RefineParams};
use serde_json::{Map, Value, json};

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
    z::object([("opens", local_time()), ("closes", z::union(vec![local_time(), z::literal(json!("24:00"))]))])
}

fn distinct(items: Option<&Value>, key: &str) -> bool {
    let list = items.and_then(Value::as_array).cloned().unwrap_or_default();
    let keys: HashSet<String> = list.iter().map(|item| item.get(key).map(Value::to_string).unwrap_or_default()).collect();
    keys.len() == list.len()
}

const DAY: i64 = 86_400_000;
const YEAR: i64 = 366 * DAY;

fn day_at(exception: &Value, key: &str) -> Option<i64> {
    exception.get(key).and_then(Value::as_str).and_then(js::parse_iso_midnight)
}

fn yearly(exception: &Value) -> bool {
    exception.get("yearly") == Some(&Value::Bool(true))
}

fn times(exception: &Value, from: i64, to: i64) -> Vec<(i64, i64)> {
    let Some(first) = day_at(exception, "date") else { return Vec::new() };
    let length = day_at(exception, "until").map_or(0, |last| last - first);
    let starts: Vec<i64> = if yearly(exception) {
        let of_year = js::iso_date(first)[4..].to_owned();
        (js::parts(from - length).year..=js::parts(to).year).filter_map(|year| js::parse_iso_midnight(&format!("{year:04}{of_year}"))).filter(|at| *at >= first).collect()
    } else {
        vec![first]
    };
    starts.into_iter().map(|at| (at, at + length)).filter(|(at, last)| *last >= from && *at <= to).collect()
}

pub fn dates_that_differ(hours: &Value, today: &str) -> Vec<Value> {
    let today = js::parse_iso_midnight(today).unwrap_or(0);
    let mut found: Vec<(i64, i64, &Value)> = Vec::new();
    for exception in hours.get("exceptions").and_then(Value::as_array).into_iter().flatten() {
        found.extend(times(exception, today - YEAR, today + 3 * YEAR).into_iter().map(|(first, last)| (first, last, exception)));
    }
    found.sort_by_key(|(first, last, exception)| (Reverse(last - first), Reverse(yearly(exception))));
    let mut dates: BTreeMap<i64, &Value> = BTreeMap::new();
    for (first, last, exception) in found {
        for at in (first..=last).step_by(DAY as usize) {
            dates.insert(at, exception);
        }
    }
    dates
        .into_iter()
        .map(|(at, exception)| {
            let mut out = Map::from_iter([("date".to_owned(), json!(js::iso_date(at))), ("windows".to_owned(), json!(windows_of(exception)))]);
            if let Some(name) = exception.get("name") {
                out.insert("name".into(), name.clone());
            }
            Value::Object(out)
        })
        .collect()
}

pub fn business_hours_value() -> z::Schema {
    z::object([
        ("weekly", z::array(z::object([("day", weekday()), ("windows", z::array(open_window()).min(1))]))),
        (
            "exceptions",
            z::array(
                z::object([
                    ("date", z::bounded_local_date()),
                    ("until", z::bounded_local_date().optional().describe("The last day, when it lasts more than one.")),
                    ("yearly", z::boolean().optional().describe("Whether it comes back on the same days every year.")),
                    ("windows", z::array(open_window()).default(json!([]))),
                    ("name", z::string().trim().min(1).max(100).optional()),
                ])
                .refine_with(
                    |e: Option<&Value>| e.is_none_or(|e| day_at(e, "until").is_none_or(|last| day_at(e, "date").is_none_or(|first| last >= first && last - first < YEAR))),
                    RefineParams { message: Some("The last day is on or after the first, and within a year of it.".into()), path: vec![PathItem::Key("until".into())], ..RefineParams::default() },
                ),
            )
            .max(366)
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
        (
            "exceptions",
            z::array(z::object([
                ("date", z::string()),
                ("until", z::string().optional()),
                ("yearly", z::boolean().optional()),
                ("windows", z::array(window_out())),
                ("name", z::string().optional()),
            ])),
        ),
    ])
}

pub fn dates_out() -> z::Schema {
    z::array(z::object([("date", z::string()), ("windows", z::array(window_out())), ("name", z::string().optional())]))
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
    let (week, tail) = hours_words(hours, today, upcoming);
    format!("{week} (times in {}).{tail}", hours.get("timeZone").and_then(Value::as_str).unwrap_or(""))
}

pub fn hours_words(hours: &Value, today: &str, upcoming: usize) -> (String, String) {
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
    let today = js::parse_iso_midnight(today).unwrap_or(0);
    let mut exceptions: Vec<(i64, i64, &Value)> = hours
        .get("exceptions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| times(e, today, today + 100 * YEAR).first().map(|(first, last)| (*first, *last, e)))
        .collect();
    exceptions.sort_by_key(|(first, last, _)| (*first, *last));
    let dates: Vec<String> = exceptions
        .into_iter()
        .take(upcoming)
        .map(|(first, last, e)| {
            let windows = windows_of(e);
            let name = e.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()).map(|n| format!(" ({n})")).unwrap_or_default();
            let every = if yearly(e) { ", every year" } else { "" };
            let days = if last > first { format!("from {} to {}", js::iso_date(first), js::iso_date(last)) } else { js::iso_date(first) };
            match (windows.is_empty(), last > first) {
                (true, true) => format!("Closed {days}{every}{name}"),
                (true, false) => format!("Closed on {days}{every}{name}"),
                _ => format!("Open {days} {}{every}{name}", windows_text(&windows)),
            }
        })
        .collect();
    let tail = if dates.is_empty() { String::new() } else { format!(" {}.", dates.join(". ")) };
    (week, tail)
}
