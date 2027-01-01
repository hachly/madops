// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, TimeZone, Utc};

const DAY_NAMES: [&str; 7] = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Freq {
    Yearly,
    Monthly,
    Weekly,
    Daily,
    Hourly,
    Minutely,
    Secondly,
}

#[derive(Clone, Debug)]
pub struct Rule {
    freq: Freq,
    interval: i64,
    count: Option<i64>,
    until: Option<i64>,
    by_day: Vec<(Option<i64>, u32)>,
    by_month_day: Vec<i64>,
    by_month: Vec<u32>,
    by_year_day: Vec<i64>,
    by_set_pos: Vec<i64>,
    wkst: u32,
}

fn number(value: &str) -> Result<i64, String> {
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("Invalid number: {value}"));
    }
    value.parse::<i64>().map_err(|_| format!("Invalid number: {value}"))
}

fn numbers(value: &str) -> Result<Vec<i64>, String> {
    value.split(',').map(number).collect()
}

fn weekday(day: &str) -> Result<(Option<i64>, u32), String> {
    if day.len() == 2 {
        return DAY_NAMES.iter().position(|d| *d == day).map(|i| (None, i as u32)).ok_or_else(|| format!("Invalid weekday string: {day}"));
    }
    let split = day.len().saturating_sub(2);
    let (n, name) = (day.get(..split).unwrap_or(""), day.get(split..).unwrap_or(""));
    let digits = n.strip_prefix(['+', '-']).unwrap_or(n);
    let index = DAY_NAMES.iter().position(|d| *d == name);
    match index {
        Some(i) if (1..=2).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()) => Ok((n.parse::<i64>().ok().filter(|v| *v != 0), i as u32)),
        _ => Err(format!("Invalid weekday string: {day}")),
    }
}

fn until_of(value: &str) -> Result<i64, String> {
    let text = value.trim_end_matches('Z');
    let parsed = if text.len() == 8 {
        NaiveDate::parse_from_str(text, "%Y%m%d").ok().and_then(|d| d.and_hms_opt(0, 0, 0))
    } else {
        NaiveDateTime::parse_from_str(text, "%Y%m%dT%H%M%S").ok()
    };
    parsed.map(|d| Utc.from_utc_datetime(&d).timestamp_millis()).ok_or_else(|| format!("Invalid UNTIL value: {value}"))
}

pub fn parse(text: &str) -> Result<Rule, String> {
    let mut rule = Rule { freq: Freq::Yearly, interval: 1, count: None, until: None, by_day: Vec::new(), by_month_day: Vec::new(), by_month: Vec::new(), by_year_day: Vec::new(), by_set_pos: Vec::new(), wkst: 0 };
    let mut freq: Option<Freq> = None;
    let mut freq_text = String::from("undefined");
    for part in text.split(';').filter(|p| !p.is_empty()) {
        let mut pieces = part.splitn(2, '=');
        let key = pieces.next().unwrap_or("").to_ascii_uppercase();
        let value = pieces.next().unwrap_or("").to_ascii_uppercase();
        match key.as_str() {
            "FREQ" => {
                freq_text = value.clone();
                freq = match value.as_str() {
                    "YEARLY" => Some(Freq::Yearly),
                    "MONTHLY" => Some(Freq::Monthly),
                    "WEEKLY" => Some(Freq::Weekly),
                    "DAILY" => Some(Freq::Daily),
                    "HOURLY" => Some(Freq::Hourly),
                    "MINUTELY" => Some(Freq::Minutely),
                    "SECONDLY" => Some(Freq::Secondly),
                    _ => None,
                };
            }
            "INTERVAL" => rule.interval = number(&value)?,
            "COUNT" => rule.count = Some(number(&value)?),
            "UNTIL" => rule.until = Some(until_of(&value)?),
            "BYDAY" | "BYWEEKDAY" => rule.by_day = value.split(',').map(weekday).collect::<Result<_, _>>()?,
            "BYMONTHDAY" => rule.by_month_day = numbers(&value)?,
            "BYMONTH" => rule.by_month = numbers(&value)?.into_iter().map(|m| m as u32).collect(),
            "BYYEARDAY" => rule.by_year_day = numbers(&value)?,
            "BYSETPOS" => rule.by_set_pos = numbers(&value)?,
            "WKST" => rule.wkst = weekday(&value)?.1,
            "BYHOUR" | "BYMINUTE" | "BYSECOND" | "BYWEEKNO" | "BYEASTER" | "DTSTART" | "TZID" => {}
            _ => return Err(format!("Unknown RRULE property '{key}'")),
        }
    }
    rule.freq = freq.ok_or_else(|| format!("Invalid frequency: {freq_text} undefined"))?;
    if rule.interval < 1 {
        rule.interval = 1;
    }
    Ok(rule)
}

fn date_of_ms(ms: i64) -> NaiveDateTime {
    Utc.timestamp_millis_opt(ms).single().map(|d| d.naive_utc()).unwrap_or_default()
}

fn ms_of(at: NaiveDateTime) -> i64 {
    Utc.from_utc_datetime(&at).timestamp_millis()
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let next = if month == 12 { NaiveDate::from_ymd_opt(year + 1, 1, 1) } else { NaiveDate::from_ymd_opt(year, month + 1, 1) };
    next.and_then(|n| n.pred_opt()).map_or(30, |d| d.day())
}

fn days_in_year(year: i32) -> i64 {
    if NaiveDate::from_ymd_opt(year, 2, 29).is_some() { 366 } else { 365 }
}

struct Filters<'a> {
    rule: &'a Rule,
    by_month_day: Vec<i64>,
    by_month: Vec<u32>,
    by_day: Vec<(Option<i64>, u32)>,
}

impl Filters<'_> {
    fn day_matches(&self, day: NaiveDate, nth_in_month: bool) -> bool {
        if !self.by_month.is_empty() && !self.by_month.contains(&day.month()) {
            return false;
        }
        if !self.by_month_day.is_empty() {
            let last = i64::from(days_in_month(day.year(), day.month()));
            let d = i64::from(day.day());
            let past_the_end = |m: i64| m > last && d == last && self.by_day.is_empty();
            if !self.by_month_day.iter().any(|m| *m == d || (*m < 0 && last + 1 + m == d) || past_the_end(*m)) {
                return false;
            }
        }
        if !self.rule.by_year_day.is_empty() {
            let yd = i64::from(day.ordinal());
            let total = days_in_year(day.year());
            if !self.rule.by_year_day.iter().any(|y| *y == yd || (*y < 0 && total + 1 + y == yd)) {
                return false;
            }
        }
        if !self.by_day.is_empty() {
            let wd = day.weekday().num_days_from_monday();
            let ordinal_ok = |n: i64| -> bool {
                let (first, last) = if nth_in_month || !self.rule.by_month.is_empty() {
                    (1, i64::from(days_in_month(day.year(), day.month())))
                } else {
                    (1, days_in_year(day.year()))
                };
                let at = if nth_in_month || !self.rule.by_month.is_empty() { i64::from(day.day()) } else { i64::from(day.ordinal()) };
                let index = (at - first) / 7 + 1;
                let from_end = (last - at) / 7 + 1;
                if n > 0 { index == n } else { from_end == -n }
            };
            let plain = matches!(self.rule.freq, Freq::Weekly | Freq::Daily | Freq::Hourly | Freq::Minutely | Freq::Secondly);
            if !self.by_day.iter().any(|(n, w)| *w == wd && (plain || n.is_none_or(ordinal_ok))) {
                return false;
            }
        }
        true
    }
}

pub struct Occurrences<'a> {
    rule: &'a Rule,
    start: NaiveDateTime,
    filters: Filters<'a>,
    period: i64,
    pending: Vec<i64>,
    emitted: i64,
    done: bool,
}

pub fn occurrences(rule: &Rule, dtstart: i64) -> Occurrences<'_> {
    let start = date_of_ms(dtstart);
    let plain = rule.by_year_day.is_empty() && rule.by_month_day.is_empty() && rule.by_day.is_empty();
    let mut by_month_day = rule.by_month_day.clone();
    let mut by_month = rule.by_month.clone();
    let mut by_day = rule.by_day.clone();
    if plain {
        match rule.freq {
            Freq::Yearly => {
                if by_month.is_empty() {
                    by_month = vec![start.month()];
                }
                by_month_day = vec![i64::from(start.day())];
            }
            Freq::Monthly => by_month_day = vec![i64::from(start.day())],
            Freq::Weekly => by_day = vec![(None, start.weekday().num_days_from_monday())],
            _ => {}
        }
    }
    Occurrences { rule, start, filters: Filters { rule, by_month_day, by_month, by_day }, period: 0, pending: Vec::new(), emitted: 0, done: false }
}

impl Occurrences<'_> {
    fn period_days(&self, index: i64) -> Vec<NaiveDateTime> {
        let step = index * self.rule.interval;
        let start = self.start;
        let time = start.time();
        let day = start.date();
        match self.rule.freq {
            Freq::Daily => {
                let d = day + Duration::days(step);
                if self.filters.day_matches(d, false) { vec![d.and_time(time)] } else { Vec::new() }
            }
            Freq::Weekly => {
                let back = (i64::from(day.weekday().num_days_from_monday()) - i64::from(self.rule.wkst)).rem_euclid(7);
                let first = day - Duration::days(back) + Duration::weeks(step);
                (0..7).map(|i| first + Duration::days(i)).filter(|d| self.filters.day_matches(*d, false)).map(|d| d.and_time(time)).collect()
            }
            Freq::Monthly => {
                let months = i64::from(day.year()) * 12 + i64::from(day.month0()) + step;
                let (year, month) = ((months.div_euclid(12)) as i32, (months.rem_euclid(12)) as u32 + 1);
                (1..=days_in_month(year, month)).filter_map(|d| NaiveDate::from_ymd_opt(year, month, d)).filter(|d| self.filters.day_matches(*d, true)).map(|d| d.and_time(time)).collect()
            }
            Freq::Yearly => {
                let year = day.year() + step as i32;
                let Some(first) = NaiveDate::from_ymd_opt(year, 1, 1) else { return Vec::new() };
                (0..days_in_year(year)).map(|i| first + Duration::days(i)).filter(|d| self.filters.day_matches(*d, false)).map(|d| d.and_time(time)).collect()
            }
            Freq::Hourly | Freq::Minutely | Freq::Secondly => {
                let unit = match self.rule.freq {
                    Freq::Hourly => Duration::hours(step),
                    Freq::Minutely => Duration::minutes(step),
                    _ => Duration::seconds(step),
                };
                let at = start + unit;
                if self.filters.day_matches(at.date(), false) { vec![at] } else { Vec::new() }
            }
        }
    }

    fn with_set_pos(&self, mut days: Vec<NaiveDateTime>) -> Vec<NaiveDateTime> {
        days.sort();
        if self.rule.by_set_pos.is_empty() {
            return days;
        }
        let len = days.len() as i64;
        let mut picked: Vec<NaiveDateTime> = self
            .rule
            .by_set_pos
            .iter()
            .filter_map(|pos| {
                let index = if *pos > 0 { pos - 1 } else { len + pos };
                (0..len).contains(&index).then(|| days[index as usize])
            })
            .collect();
        picked.sort();
        picked.dedup();
        picked
    }
}

const MAX_PERIODS: i64 = 200_000;

impl Iterator for Occurrences<'_> {
    type Item = i64;

    fn next(&mut self) -> Option<i64> {
        loop {
            if self.done {
                return None;
            }
            if let Some(at) = (!self.pending.is_empty()).then(|| self.pending.remove(0)) {
                if self.rule.until.is_some_and(|until| at > until) {
                    self.done = true;
                    return None;
                }
                if self.rule.count.is_some_and(|count| self.emitted >= count) {
                    self.done = true;
                    return None;
                }
                self.emitted += 1;
                return Some(at);
            }
            if self.period > MAX_PERIODS {
                self.done = true;
                return None;
            }
            let days = self.period_days(self.period);
            let first = ms_of(self.start);
            self.pending = self.with_set_pos(days).into_iter().map(ms_of).filter(|at| *at >= first).collect();
            if let Some(year) = self.pending.first().map(|at| date_of_ms(*at).year())
                && year > 9999
            {
                self.done = true;
            }
            self.period += 1;
        }
    }
}

pub fn after(rule: &Rule, dtstart: i64, at: i64, inclusive: bool) -> Option<i64> {
    occurrences(rule, dtstart).find(|next| if inclusive { *next >= at } else { *next > at })
}

pub fn between(rule: &Rule, dtstart: i64, from: i64, to: i64, inclusive: bool) -> Vec<i64> {
    occurrences(rule, dtstart)
        .skip_while(|at| if inclusive { *at < from } else { *at <= from })
        .take_while(|at| if inclusive { *at <= to } else { *at < to })
        .collect()
}
