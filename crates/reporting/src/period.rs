// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::error::ToolError;
use madops_base::js::date_parse;
use madops_base::json::iso_ms;
use madops_base::record::invalid;
use madops_base::shared::wall_clock::{LocalDate, LocalUnit, add_days, add_months, date_of, first_date_of, instant_at, is_local_date, next_first_date, offset_at, start_of_day};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub from: i64,
    pub to: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interval {
    Day,
    Week,
    Month,
}

impl Interval {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "day" => Some(Self::Day),
            "week" => Some(Self::Week),
            "month" => Some(Self::Month),
            _ => None,
        }
    }

    fn unit(self) -> LocalUnit {
        match self {
            Self::Day => LocalUnit::Day,
            Self::Week => LocalUnit::Week,
            Self::Month => LocalUnit::Month,
        }
    }
}

pub fn bucket_of(date: &str, interval: Interval) -> LocalDate {
    first_date_of(date, interval.unit(), 1)
}

pub fn buckets(span: Span, zone: &str, interval: Interval) -> Vec<LocalDate> {
    let first = bucket_of(&date_of(span.from, zone), interval);
    let last = date_of(span.from.max(span.to - 1), zone);
    let mut out = Vec::new();
    let mut d = first;
    while d.as_str() <= last.as_str() && out.len() < 2000 {
        let next = next_first_date(&d, interval.unit(), 1);
        out.push(d);
        d = next;
    }
    out
}

pub fn resolve_period(period: &Value, zone: &str, now: i64, path: &str) -> Result<Span, ToolError> {
    if let Some(from) = period.get("from") {
        let edge = |at: &str, days: i64| if is_local_date(at) { Some(start_of_day(&add_days(at, days), zone)) } else { date_parse(at) };
        let from = from.as_str().and_then(|at| edge(at, 0));
        let to = period.get("to").and_then(Value::as_str).and_then(|at| edge(at, 1));
        return match (from, to) {
            (Some(from), Some(to)) if to > from => Ok(Span { from, to }),
            _ => Err(invalid(path, "The period is not valid: it ends before it starts.")),
        };
    }
    let today = date_of(now, zone);
    let days = |first: &str, after_last: &str| Span { from: start_of_day(first, zone), to: start_of_day(after_last, zone) };
    let week = first_date_of(&today, LocalUnit::Week, 1);
    let month = first_date_of(&today, LocalUnit::Month, 1);
    let year = format!("{}-01-01", &today[..4]);
    Ok(match period.get("preset").and_then(Value::as_str).unwrap_or("") {
        "today" => days(&today, &add_days(&today, 1)),
        "yesterday" => days(&add_days(&today, -1), &today),
        "this-week" => days(&week, &add_days(&week, 7)),
        "last-week" => days(&add_days(&week, -7), &week),
        "this-month" => days(&month, &add_months(&month, 1)),
        "last-month" => days(&add_months(&month, -1), &month),
        "last-7-days" => days(&add_days(&today, -6), &add_days(&today, 1)),
        "last-30-days" => days(&add_days(&today, -29), &add_days(&today, 1)),
        "last-90-days" => days(&add_days(&today, -89), &add_days(&today, 1)),
        "this-year" => days(&year, &add_months(&year, 12)),
        _ => days(&add_days(&add_months(&today, -12), 1), &add_days(&today, 1)),
    })
}

fn is_leap_day(date: &str) -> bool {
    date.ends_with("-02-29")
}

fn year_before(at: i64, zone: &str, forward: bool) -> i64 {
    let date = date_of(at, zone);
    let earlier = if is_leap_day(&date) && forward { add_days(&add_months(&date, -12), 1) } else { add_months(&date, -12) };
    let start = start_of_day(&date, zone);
    if at == start {
        return start_of_day(&earlier, zone);
    }
    let midnight = date_parse(&format!("{date}T00:00:00Z")).unwrap_or(0);
    let wall = at + offset_at(at, zone) - midnight;
    let ms = wall % 1000;
    let seconds = wall.div_euclid(1000);
    let time = format!("{:02}:{:02}:{:02}", seconds.div_euclid(3600), seconds.div_euclid(60) % 60, seconds % 60);
    instant_at(&earlier, &time, zone) + ms
}

pub fn previous_of(span: Span, compare: &str, zone: &str) -> Span {
    if compare == "previous-period" {
        return Span { from: span.from - (span.to - span.from), to: span.from };
    }
    let first = date_of(span.from, zone);
    let from = year_before(span.from, zone, false);
    let to = year_before(span.to, zone, !(is_leap_day(&first) && date_of(span.to, zone) == first));
    let end = if to > from { to } else { from + (span.to - span.from) };
    Span { from, to: end.min(span.from) }
}

pub fn iso_span(span: Span) -> Value {
    json!({ "from": iso_ms(span.from), "to": iso_ms(span.to) })
}
